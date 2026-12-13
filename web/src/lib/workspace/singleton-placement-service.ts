import { createRandomId } from '$lib/utils/random-id.js';
import {
	portableSingletonDescriptor,
	singletonSurfaceId,
	type PortableSingletonKind,
	type WorkspaceLayoutSnapshot,
	type WorkspacePartitionId,
	type WorkspaceWindowId,
} from './surface-types.js';
import type { WorkspaceSplitAdmissionResolver } from './window-geometry-policy.js';
import { collectWindowNodes, windowIdOfSurface, windowNodeById } from './window-tree.js';
import type { WorkspacePresentationController } from './workspace-presentation-controller.svelte.js';
import {
	requireWorkspaceNewWindowEdge,
	WorkspaceSplitBlockedError,
} from './workspace-split-blocked-error.js';

interface SingletonPlacementDeps {
	presentation: Pick<
		WorkspacePresentationController,
		| 'layout'
		| 'isMobile'
		| 'currentWindowId'
		| 'lastFocusedWindowId'
		| 'focusMobileSingleton'
		| 'focusSurface'
		| 'presentSurface'
		| 'commit'
	>;
	surfaceReservations: ReadonlySet<string>;
	windowReservations: ReadonlySet<WorkspaceWindowId>;
	cancelBeforeInertTransition(): void;
	resolveSplitAdmission: WorkspaceSplitAdmissionResolver;
	resolveWindowId(snapshot: WorkspaceLayoutSnapshot, preferred: WorkspaceWindowId | null): WorkspaceWindowId;
}

export class SingletonPlacementService {
	constructor(private readonly deps: SingletonPlacementDeps) {}

	async openAsTab(
		kind: PortableSingletonKind,
		windowId: WorkspaceWindowId,
	): Promise<void> {
		const surfaceId = singletonSurfaceId(kind);
		if (this.deps.surfaceReservations.has(surfaceId)) return;
		if (this.deps.presentation.isMobile) {
			await this.deps.presentation.focusMobileSingleton(kind);
			return;
		}
		this.deps.cancelBeforeInertTransition();
		const current = await this.deps.presentation.commit((latest) => {
			if (!windowNodeById(latest.desktopRoot, windowId) || this.deps.windowReservations.has(windowId)) {
				return [];
			}
			const existingWindowId = windowIdOfSurface(latest.desktopRoot, surfaceId);
			if (existingWindowId === windowId) {
				return [{ type: 'activate-window-tab', windowId, surfaceId }];
			}
			if (latest.surfaces[surfaceId]) {
				return [{ type: 'move-tab', surfaceId, destinationWindowId: windowId }];
			}
			return [
				{
					type: 'register-surface',
					surface: portableSingletonDescriptor(kind),
					windowId,
				},
				{ type: 'activate-window-tab', windowId, surfaceId },
			];
		});
		if (current && this.deps.presentation.layout.surface(surfaceId)) this.deps.presentation.presentSurface(surfaceId);
	}

	async openInNewWindow(
		kind: PortableSingletonKind,
		anchorWindowId?: WorkspaceWindowId,
	): Promise<void> {
		if (this.deps.presentation.isMobile) {
			await this.deps.presentation.focusMobileSingleton(kind);
			return;
		}
		const surfaceId = singletonSurfaceId(kind);
		if (this.deps.surfaceReservations.has(surfaceId)) return;
		if (this.deps.presentation.layout.surface(surfaceId)) {
			await this.deps.presentation.focusSurface(surfaceId, this.deps.surfaceReservations);
			return;
		}
		const newWindowId = `window-${createRandomId()}` as WorkspaceWindowId;
		const partitionId = `partition-${createRandomId()}` as WorkspacePartitionId;
		this.deps.cancelBeforeInertTransition();
		const current = await this.deps.presentation.commit((latest) => {
			if (latest.surfaces[surfaceId] || this.deps.surfaceReservations.has(surfaceId)) return [];
			if (
				collectWindowNodes(latest.desktopRoot).every((workspaceWindow) =>
					this.deps.windowReservations.has(workspaceWindow.id),
				)
			) {
				return [];
			}
			const anchor = this.deps.resolveWindowId(
				latest,
				anchorWindowId ?? this.deps.presentation.lastFocusedWindowId,
			);
			if (this.deps.windowReservations.has(anchor)) return [];
			const edge = requireWorkspaceNewWindowEdge(this.deps.resolveSplitAdmission, latest, anchor);
			if (!edge) return [];
			return [
				{
					type: 'register-surface-in-new-window',
					surface: portableSingletonDescriptor(kind),
					targetWindowId: anchor,
					edge,
					newWindowId,
					partitionId,
				},
			];
		});
		if (current && this.deps.presentation.layout.surface(surfaceId)) this.deps.presentation.presentSurface(surfaceId);
	}

	async open(kind: PortableSingletonKind): Promise<void> {
		try {
			await this.openInNewWindow(kind);
		} catch (error) {
			if (!(error instanceof WorkspaceSplitBlockedError)) throw error;
			await this.openAsTab(kind, this.deps.presentation.currentWindowId);
		}
	}
}
