import type {
	WorkspaceBrowserTabs,
	WorkspaceFiles,
	WorkspaceSingletons,
	WorkspaceWorkflows,
} from './workspace-resource-ports.js';
import type { GitMutationCoordinator } from '$lib/git/surface/git-mutations.svelte.js';
import {
	disposeClosedSurface,
	prepareSurfaceClose,
	type CloseLease,
	surfaceCloseMutation,
	type SurfaceCloseGuardRequest,
} from './workspace-surface-lifecycle.js';
import {
	isConversationSurface,
	workspaceConversationCount,
	type SurfaceDescriptor,
	type WorkspaceLayoutReader,
	type WorkspaceLayoutSnapshot,
	type WorkspaceWindowId,
} from './surface-types.js';
import { collectWindowNodes, windowIdOfSurface, windowNodeById } from './window-tree.js';
import { finalRunSlotWindow } from './workspace-conversation-close.js';
import type { WorkspaceMutationPlan } from './workspace-transition-arbiter.js';

type CloseTarget =
	| { windowIds: readonly WorkspaceWindowId[] }
	| { windowId: WorkspaceWindowId; keptSurfaceId: string };

interface ReservationSet<T> {
	has(value: T): boolean;
	add(value: T): unknown;
	delete(value: T): unknown;
}

interface WorkspaceWindowDestructionServiceDeps {
	layout: WorkspaceLayoutReader;
	files: WorkspaceFiles;
	singletons: WorkspaceSingletons;
	workflows: WorkspaceWorkflows;
	gitMutations?: Pick<GitMutationCoordinator, 'pendingCount'>;
	surfaceReservations: ReservationSet<string>;
	windowReservations: ReservationSet<WorkspaceWindowId>;
	commitDestroyedRemovals(
		surfaceIds: readonly string[],
		plan: WorkspaceMutationPlan,
		resolveTarget?: (next: WorkspaceLayoutSnapshot) => string | null,
	): Promise<boolean>;
	confirmClose(request: SurfaceCloseGuardRequest): Promise<boolean>;
	clearAttachmentError(surfaceId: string): void;
	afterTerminalReleased(terminalId: string): Promise<void>;
	onTerminalLauncherDismissed?(): void;
	browserTabs?: Pick<WorkspaceBrowserTabs, 'release'>;
	present(surfaceId: string): void;
}

export class WorkspaceWindowDestructionService {
	constructor(private readonly deps: WorkspaceWindowDestructionServiceDeps) {}

	isSurfaceBlocked(surfaceId: string): boolean {
		const snapshot = this.deps.layout.snapshot;
		const slotWindowId = finalRunSlotWindow(snapshot, surfaceId);
		if (slotWindowId !== null) {
			return (
				this.deps.surfaceReservations.has(surfaceId) ||
				this.deps.windowReservations.has(slotWindowId)
			);
		}
		if (this.#isSurfaceUnavailable(surfaceId)) return true;
		if (
			isConversationSurface(snapshot.surfaces[surfaceId]) &&
			workspaceConversationCount(snapshot) <= 1
		) {
			return true;
		}
		const ownerWindowId = windowIdOfSurface(snapshot.desktopRoot, surfaceId);
		if (!ownerWindowId) return false;
		if (this.deps.windowReservations.has(ownerWindowId)) return true;
		const owner = windowNodeById(snapshot.desktopRoot, ownerWindowId);
		return owner?.tabs.order.length === 1 && collectWindowNodes(snapshot.desktopRoot).length === 1;
	}

	isWindowBlocked(windowId: WorkspaceWindowId): boolean {
		return !this.#availableSurfaceIds({ windowIds: [windowId] });
	}

	async close(windowId: WorkspaceWindowId): Promise<boolean> {
		return this.#destroy({ windowIds: [windowId] });
	}

	isOtherTabsBlocked(windowId: WorkspaceWindowId, keptSurfaceId: string): boolean {
		return !this.#availableSurfaceIds({ windowId, keptSurfaceId });
	}

	closeOtherTabs(windowId: WorkspaceWindowId, keptSurfaceId: string): Promise<boolean> {
		return this.#destroy({ windowId, keptSurfaceId }, windowId);
	}

	isOtherWindowsBlocked(keptWindowId: WorkspaceWindowId): boolean {
		return !this.#availableSurfaceIds(this.#otherWindows(keptWindowId));
	}

	async closeOthers(keptWindowId: WorkspaceWindowId): Promise<boolean> {
		return this.#destroy(this.#otherWindows(keptWindowId), keptWindowId);
	}

	#otherWindows(keptWindowId: WorkspaceWindowId): CloseTarget {
		const windows = collectWindowNodes(this.deps.layout.snapshot.desktopRoot);
		return {
			windowIds: windows.filter((window) => window.id !== keptWindowId).map((window) => window.id),
		};
	}

	#availableSurfaceIds(target: CloseTarget): string[] | null {
		const snapshot = this.deps.layout.snapshot;
		const windows = collectWindowNodes(snapshot.desktopRoot);
		if (windows.some((window) => this.deps.windowReservations.has(window.id))) return null;
		if ('keptSurfaceId' in target && this.deps.surfaceReservations.has(target.keptSurfaceId)) {
			return null;
		}
		const ids = surfacesToClose(snapshot, target);
		return ids?.some((id) => this.#isSurfaceUnavailable(id)) ? null : ids;
	}

	async #destroy(target: CloseTarget, focusWindowId?: WorkspaceWindowId): Promise<boolean> {
		const initial = this.deps.layout.snapshot;
		const affectedSurfaceIds = this.#availableSurfaceIds(target);
		if (!affectedSurfaceIds) return false;
		const reservedWindowIds = collectWindowNodes(initial.desktopRoot).map((window) => window.id);
		for (const windowId of reservedWindowIds) this.deps.windowReservations.add(windowId);
		for (const surfaceId of affectedSurfaceIds) this.deps.surfaceReservations.add(surfaceId);
		let removedDescriptors = descriptorsForSurfaces(initial, affectedSurfaceIds);
		let releasedTerminalIds: string[] = [];
		let removalPlanned = false;
		let lease: CloseLease | null = null;
		try {
			lease = await prepareSurfaceClose(this.deps, removedDescriptors);
			if (!lease) return false;
			const { canPublish } = lease;
			const plan: WorkspaceMutationPlan = (latest) => {
				removalPlanned = false;
				const latestWindows = collectWindowNodes(latest.desktopRoot);
				if (
					latestWindows.some((workspaceWindow) => !reservedWindowIds.includes(workspaceWindow.id))
				) {
					return [];
				}
				const latestAffectedSurfaceIds = surfacesToClose(latest, target);
				if (!latestAffectedSurfaceIds) return [];
				if (latestAffectedSurfaceIds.some((surfaceId) => !affectedSurfaceIds.includes(surfaceId))) {
					return [];
				}
				removedDescriptors = descriptorsForSurfaces(latest, latestAffectedSurfaceIds);
				if (!canPublish()) return [];
				removalPlanned = true;
				return 'windowIds' in target
					? target.windowIds.map((windowId) => ({ type: 'close-window', windowId }))
					: removedDescriptors.map(surfaceCloseMutation);
			};
			const fallbackFocusSurface = (snapshot: WorkspaceLayoutSnapshot): string | null => {
				const focusWindow = focusWindowId
					? windowNodeById(snapshot.desktopRoot, focusWindowId)
					: collectWindowNodes(snapshot.desktopRoot)[0];
				return focusWindow?.tabs.activeId ?? null;
			};
			const current = await this.deps.commitDestroyedRemovals(affectedSurfaceIds, plan, (next) =>
				removalPlanned ? fallbackFocusSurface(next) : null,
			);
			if (!removalPlanned) return false;
			releasedTerminalIds = removedDescriptors.flatMap((surface) =>
				surface.type === 'terminal' ? [surface.terminalId] : [],
			);
			for (const surface of removedDescriptors) {
				const disposal = disposeClosedSurface(this.deps, surface);
				if (disposal) await disposal;
			}
			if (current) {
				const focusSurfaceId = fallbackFocusSurface(this.deps.layout.snapshot);
				if (focusSurfaceId) this.deps.present(focusSurfaceId);
			}
			return true;
		} finally {
			lease?.release();
			for (const windowId of reservedWindowIds) this.deps.windowReservations.delete(windowId);
			for (const surfaceId of affectedSurfaceIds) this.deps.surfaceReservations.delete(surfaceId);
			for (const terminalId of releasedTerminalIds) {
				await this.deps.afterTerminalReleased(terminalId);
			}
		}
	}

	#isSurfaceUnavailable(surfaceId: string): boolean {
		if (this.deps.surfaceReservations.has(surfaceId)) return true;
		const surface = this.deps.layout.surface(surfaceId);
		if (!surface) return true;
		if (this.deps.gitMutations?.pendingCount(surfaceId)) return true;
		if (surface.type === 'file') {
			return this.deps.files.get(surface.fileSessionId)?.mutationGuarded ?? false;
		}
		if (surface.type === 'singleton' && surface.kind === 'commit') {
			return !(this.deps.singletons.commitIfPresent()?.canClose ?? true);
		}
		if (surface.type === 'singleton' && surface.kind === 'tickets')
			return this.deps.singletons.ticketsIfPresent()?.drafts.pending ?? false;
		return false;
	}
}

function surfacesToClose(snapshot: WorkspaceLayoutSnapshot, target: CloseTarget): string[] | null {
	let ids: string[];
	if ('windowIds' in target) {
		const windows = collectWindowNodes(snapshot.desktopRoot).filter((window) =>
			target.windowIds.includes(window.id),
		);
		if (windows.length !== target.windowIds.length) return null;
		ids = windows.flatMap((window) => window.tabs.order);
	} else {
		const window = windowNodeById(snapshot.desktopRoot, target.windowId);
		if (!window?.tabs.order.includes(target.keptSurfaceId)) return null;
		ids = window.tabs.order.filter((id) => id !== target.keptSurfaceId);
	}
	if (ids.length === 0) return null;
	const closingConversations = ids.filter((id) => isConversationSurface(snapshot.surfaces[id]));
	return closingConversations.length >= workspaceConversationCount(snapshot) ? null : ids;
}

function descriptorsForSurfaces(
	snapshot: WorkspaceLayoutSnapshot,
	surfaceIds: readonly string[],
): SurfaceDescriptor[] {
	return surfaceIds.flatMap((surfaceId) => {
		const surface = snapshot.surfaces[surfaceId];
		return surface ? [surface] : [];
	});
}
