import { planInWindow, planInNewWindow } from './placement-plans.js';
import type { PlacementContext } from './placement-context.js';
import * as m from '$lib/paraglide/messages.js';
import type { PlacedTerminalSession, WorkspaceTerminals } from '../workspace-resource-ports.js';
import { createRandomId } from '$lib/utils/random-id.js';
import {
	TERMINAL_LAUNCHER_ID,
	terminalSurfaceId,
	type WorkspaceWindowId,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
} from '../surface-types.js';
import { windowIdOfSurface, windowNodeById } from '../window-tree.js';
import { reduceWorkspaceLayout } from '../workspace-layout.svelte.js';
import type { WorkspaceMutationPlan } from '../workspace-transition-arbiter.js';
import { isCanonicalFirstRunLayout } from '../canonical-layout.js';
import { requireWorkspaceNewWindowEdge } from '../workspace-split-blocked-error.js';
import type { TerminalCreationTarget } from '../workspace-project-path-resolution.js';
import type { ProjectTarget } from '$shared/project-resolution';
import { effectiveExecutorId } from '$shared/executors';

interface TerminalCloseGuardRequest {
	surfaceId: string;
	title: string;
	description: string;
	confirmLabel: string;
}

interface MobileReturnPlan {
	activeId: string;
	returnStack: WorkspaceLayoutSnapshot['mobileReturnStack'];
}

interface TerminalPlacementServiceDeps extends PlacementContext {
	terminals: WorkspaceTerminals;
	reservations: Pick<Set<string>, 'add' | 'delete'>;
	commitDestroyedRemoval(surfaceId: string, mutations: WorkspaceMutationPlan): Promise<boolean>;
	resolveCurrentProjectPath(executorId?: string): Promise<TerminalCreationTarget>;
	resolveProjectTarget(target: ProjectTarget): Promise<TerminalCreationTarget>;
	currentProjectExecutorId(): string;
	windowOf(surfaceId: string): WorkspaceWindowId | null;
	defaultActiveId(): string;
	lastFocusedTerminalId(): string | null;
	resolveMobileReturn(
		excluding: string | ReadonlySet<string>,
		snapshot?: WorkspaceLayoutSnapshot,
		sourceSnapshot?: WorkspaceLayoutSnapshot,
	): MobileReturnPlan;
	confirmClose(request: TerminalCloseGuardRequest): Promise<boolean>;
	clearAttachmentError(surfaceId: string): void;
}

export class TerminalPlacementService {
	#terminalCreateRequestIds = new Map<string, string>();
	#terminalCreatePromises = new Map<string, Promise<string>>();
	#terminalTerminateRequestIds = new Map<string, string>();
	#pendingTerminatedTerminalIds = new Set<string>();

	constructor(private readonly deps: TerminalPlacementServiceDeps) {}

	create(windowId: WorkspaceWindowId, requestKey?: string, executorId?: string): Promise<string> {
		return this.#createAndPlace({ kind: 'tab', windowId }, requestKey, executorId);
	}

	createInNewWindow(
		anchorWindowId: WorkspaceWindowId,
		requestKey?: string,
		executorId?: string,
	): Promise<string> {
		if (this.deps.isMobile())
			return this.create(this.deps.layout.defaultWindowId, requestKey, executorId);
		return this.#createAndPlace(
			{ kind: 'split', windowId: anchorWindowId },
			requestKey,
			executorId,
		);
	}

	async #createAndPlace(
		placement: { kind: 'tab' | 'split'; windowId: WorkspaceWindowId },
		requestKey?: string,
		executorId?: string,
		captured?: TerminalCreationTarget,
	): Promise<string> {
		const target = captured ?? this.#windowCreationTarget(placement.windowId, executorId);
		this.deps.cancelDrag();
		if (
			placement.kind === 'split' &&
			(!requestKey || !this.#hasPendingCreate(this.#createKey(requestKey, executorId, target)))
		) {
			const snapshot = this.deps.layout.snapshot;
			const anchor = this.deps.resolveWindowOrDefault(snapshot, placement.windowId);
			if (!requireWorkspaceNewWindowEdge(this.deps.resolveSplitAdmission, snapshot, anchor))
				throw new Error('The target window is no longer available');
		}
		const terminalId = requestKey
			? await this.#retryCreate(requestKey, executorId, target)
			: await this.#createWithRequestId(createRandomId(), executorId, target);
		const surfaceId = terminalSurfaceId(terminalId);
		const split = placement.kind === 'split' ? this.deps.newWindowIds() : null;
		let current = false;
		try {
			current = await this.deps.commit(
				(latest) => {
					this.#assertRetainedTerminal(terminalId);
					const windowId = this.deps.resolveWindowOrDefault(latest, placement.windowId);
					const mutations: WorkspaceLayoutMutation[] = [];
					const exists = Boolean(latest.surfaces[surfaceId]);
					if (
						(split || !exists) &&
						latest.surfaces[TERMINAL_LAUNCHER_ID]?.type === 'terminal-launcher' &&
						!this.deps.isSurfaceReserved(TERMINAL_LAUNCHER_ID)
					) {
						mutations.push({ type: 'remove-surface', surfaceId: TERMINAL_LAUNCHER_ID });
					}
					const mobile = this.deps.isMobile();
					if (exists) {
						const from = windowIdOfSurface(latest.desktopRoot, surfaceId);
						mutations.push(
							from === windowId
								? { type: 'activate-window-tab', windowId, surfaceId }
								: { type: 'move-tab', surfaceId, destinationWindowId: windowId },
						);
					} else if (split && !mobile) {
						const edge = requireWorkspaceNewWindowEdge(
							this.deps.resolveSplitAdmission,
							latest,
							windowId,
						);
						if (!edge) return [];
						mutations.push(...planInNewWindow({ id: surfaceId, type: 'terminal', terminalId }, windowId, edge, split));
					} else {
						mutations.push(...planInWindow({ id: surfaceId, type: 'terminal', terminalId }, windowId));
					}
					if (mobile)
						mutations.push({
							type: 'set-mobile-presentation',
							activeId: surfaceId,
							returnStack: latest.mobileReturnStack,
						});
					return mutations;
				},
				{ requiredPublication: true },
			);
			if (!this.#placementResolved(terminalId)) {
				throw new Error(`Terminal surface was not placed: ${surfaceId}`);
			}
		} catch (error) {
			await this.#rollbackUnplaced(terminalId, error);
		}
		if (current && this.deps.layout.surface(surfaceId)) this.deps.present(surfaceId);
		return terminalId;
	}

	async createReplacing(
		currentTerminalId: string,
		requestKey?: string,
		executorId?: string,
	): Promise<string> {
		const source = this.deps.terminals.sessions[currentTerminalId]?.metadata;
		const sourceExecutor = this.deps.terminals.executorIdFor(currentTerminalId);
		const target: TerminalCreationTarget = {
			executorId: executorId ?? sourceExecutor,
			projectPath:
				source && (!executorId || executorId === sourceExecutor)
					? source.initialWorkingDirectory
					: null,
		};
		const currentSurfaceId = terminalSurfaceId(currentTerminalId);
		const currentSurface = this.deps.layout.surface(currentSurfaceId);
		if (currentSurface?.type !== 'terminal' || this.deps.isSurfaceReserved(currentSurfaceId)) {
			throw new Error('The current terminal tab is no longer available');
		}
		this.deps.reservations.add(currentSurfaceId);
		try {
			const terminalId = requestKey
				? await this.#retryCreate(requestKey, target.executorId, target)
				: await this.#createWithRequestId(createRandomId(), target.executorId, target);
			const surfaceId = terminalSurfaceId(terminalId);
			let current = false;
			try {
				current = await this.deps.commit(
					(latest) => {
						this.#assertRetainedTerminal(terminalId);
						const latestSurface = latest.surfaces[currentSurfaceId];
						if (latestSurface?.type !== 'terminal') {
							throw new Error('The current terminal tab changed before it could be replaced');
						}
						return [
							{
								type: 'replace-surface',
								previousId: currentSurfaceId,
								surface: { id: surfaceId, type: 'terminal', terminalId },
							},
						];
					},
					{ requiredPublication: true },
				);
			} catch (error) {
				await this.#rollbackUnplaced(terminalId, error);
			}
			if (!current) return terminalId;
			this.deps.present(surfaceId);
			return terminalId;
		} finally {
			this.deps.reservations.delete(currentSurfaceId);
		}
	}

	async open(terminalId: string, preferredWindowId: WorkspaceWindowId): Promise<void> {
		if (!this.deps.terminals.sessions[terminalId]) return;
		const surfaceId = terminalSurfaceId(terminalId);
		if (this.deps.layout.surface(surfaceId)) {
			await this.deps.focusSurface(surfaceId);
			return;
		}
		const current = await this.deps.commit((latest) => {
			const destinationWindowId = this.deps.resolveWindowOrDefault(latest, preferredWindowId);
			const mutations = planInWindow({ id: surfaceId, type: 'terminal', terminalId }, destinationWindowId);
			if (this.deps.isMobile()) {
				mutations.push({
					type: 'set-mobile-presentation',
					activeId: surfaceId,
					returnStack: latest.mobileReturnStack,
				});
			}
			return mutations;
		});
		if (current) this.deps.present(surfaceId);
	}

	async switch(currentTerminalId: string, nextTerminalId: string): Promise<void> {
		if (currentTerminalId === nextTerminalId || !this.deps.terminals.sessions[nextTerminalId]) {
			return;
		}
		const currentSurfaceId = terminalSurfaceId(currentTerminalId);
		const nextSurfaceId = terminalSurfaceId(nextTerminalId);
		const current = await this.deps.commit((latest) => {
			const currentSurface = latest.surfaces[currentSurfaceId];
			if (currentSurface?.type !== 'terminal') return [];
			const nextSurface = latest.surfaces[nextSurfaceId];
			if (nextSurface) {
				if (nextSurface.type !== 'terminal') return [];
				if (this.deps.isMobile()) {
					return [
						{
							type: 'set-mobile-presentation',
							activeId: nextSurfaceId,
							returnStack: latest.mobileReturnStack,
						},
					];
				}
				return [
					{
						type: 'swap-terminal-placements',
						firstSurfaceId: currentSurfaceId,
						secondSurfaceId: nextSurfaceId,
					},
				];
			}
			return [
				{
					type: 'replace-surface',
					previousId: currentSurfaceId,
					surface: { id: nextSurfaceId, type: 'terminal', terminalId: nextTerminalId },
				},
			];
		});
		if (current) this.deps.present(nextSurfaceId);
	}

	async terminate(terminalId: string): Promise<boolean> {
		const session = this.deps.terminals.sessions[terminalId];
		if (!session) return false;
		const surfaceId = terminalSurfaceId(terminalId);
		if (this.deps.isSurfaceReserved(surfaceId)) return false;
		this.deps.reservations.add(surfaceId);
		let terminationAccepted = false;
		try {
			if (
				(session.metadata.processStatus === 'running' || session.attachmentState === 'attached') &&
				!(await this.deps.confirmClose({
					surfaceId,
					title: m.terminal_terminate_title({
						name: this.deps.terminals.displayName(session.metadata),
					}),
					description: m.terminal_terminate_description(),
					confirmLabel: m.terminal_terminate(),
				}))
			) {
				return false;
			}
			await this.#requestAndDisposeTermination(terminalId);
			terminationAccepted = true;
			return true;
		} finally {
			this.deps.reservations.delete(surfaceId);
			const terminatedRemotely = this.#pendingTerminatedTerminalIds.delete(terminalId);
			if (terminationAccepted || terminatedRemotely) {
				await this.handleTerminated(terminalId);
			}
		}
	}

	async handleTerminated(terminalId: string): Promise<void> {
		const surfaceId = terminalSurfaceId(terminalId);
		this.#terminalTerminateRequestIds.delete(terminalId);
		if (this.deps.isSurfaceReserved(surfaceId)) {
			this.#pendingTerminatedTerminalIds.add(terminalId);
			return;
		}
		this.#pendingTerminatedTerminalIds.delete(terminalId);
		const surface = this.deps.layout.surface(surfaceId);
		if (surface?.type !== 'terminal' || surface.terminalId !== terminalId) {
			await this.deps.commit([{ type: 'forget-terminal', terminalId }]);
			return;
		}
		this.deps.reservations.add(surfaceId);
		try {
			const sourceWindowId = this.deps.windowOf(surfaceId);
			let mobileFallbackId: string | null = null;
			const current = await this.deps.commitDestroyedRemoval(surfaceId, (latest) => {
				if (!latest.surfaces[surfaceId]) return [];
				const mutations: WorkspaceLayoutMutation[] = [{ type: 'forget-terminal', terminalId }];
				if (this.deps.isMobile() && latest.mobileActiveSurfaceId === surfaceId) {
					const fallback = this.deps.resolveMobileReturn(
						surfaceId,
						reduceWorkspaceLayout(latest, mutations),
						latest,
					);
					mobileFallbackId = fallback.activeId;
					mutations.push({
						type: 'set-mobile-presentation',
						activeId: fallback.activeId,
						returnStack: fallback.returnStack,
					});
				}
				return mutations;
			});
			this.deps.clearAttachmentError(surfaceId);
			if (!current) return;
			const sourceWindowActive = sourceWindowId
				? windowNodeById(this.deps.layout.snapshot.desktopRoot, sourceWindowId)?.tabs.activeId
				: null;
			const fallbackSurfaceId =
				mobileFallbackId ?? sourceWindowActive ?? this.deps.defaultActiveId();
			this.deps.present(fallbackSurfaceId);
		} finally {
			this.deps.reservations.delete(surfaceId);
		}
	}

	async afterPlacementReleased(terminalId: string): Promise<void> {
		if (this.#pendingTerminatedTerminalIds.delete(terminalId)) {
			await this.handleTerminated(terminalId);
			return;
		}
		const surfaceId = terminalSurfaceId(terminalId);
		if (this.deps.layout.surface(surfaceId) || this.deps.isSurfaceReserved(surfaceId)) return;
		const session = this.deps.terminals.sessions[terminalId];
		if (session?.metadata.processStatus !== 'exited') return;
		this.deps.reservations.add(surfaceId);
		let terminationAccepted = false;
		try {
			await this.#requestAndDisposeTermination(terminalId);
			terminationAccepted = true;
		} finally {
			this.deps.reservations.delete(surfaceId);
			const terminatedRemotely = this.#pendingTerminatedTerminalIds.delete(terminalId);
			if (terminationAccepted || terminatedRemotely) {
				await this.handleTerminated(terminalId);
			}
		}
	}

	async focusMostRecentOrCreate(preferredWindowId: WorkspaceWindowId): Promise<void> {
		const executorId =
			this.creationExecutorId(preferredWindowId) ?? this.deps.currentProjectExecutorId();
		if (await this.#focusMostRecent(preferredWindowId, executorId, () => true)) return;
		await this.create(preferredWindowId, `terminal-empty-state:${preferredWindowId}`, executorId);
	}

	async focusRunningOrCreateForProject(
		windowId: WorkspaceWindowId,
		project: ProjectTarget,
	): Promise<void> {
		const executorId = effectiveExecutorId(project.executorId);
		const focused = await this.#focusMostRecent(
			windowId,
			executorId,
			({ metadata }) =>
				metadata.processStatus === 'running' &&
				this.deps.terminals.executorIdFor(metadata.terminalId) === executorId,
		);
		if (focused) return;
		const target = await this.deps.resolveProjectTarget(project);
		await this.#createAndPlace(
			{ kind: 'tab', windowId },
			`terminal-project:${windowId}:${target.projectPath}`,
			executorId,
			target,
		);
	}

	async #focusMostRecent(
		preferredWindowId: WorkspaceWindowId,
		executorId: string,
		accepts: (session: PlacedTerminalSession) => boolean,
	): Promise<boolean> {
		let terminal = this.#mostRecentSession(accepts);
		if (!terminal && this.deps.terminals.executorInventories[executorId]?.status !== 'ready') {
			await this.deps.terminals.list(executorId);
			terminal = this.#mostRecentSession(accepts);
		}
		if (!terminal) return false;
		await this.open(terminal.metadata.terminalId, preferredWindowId);
		return true;
	}

	#mostRecentSession(
		accepts: (session: PlacedTerminalSession) => boolean,
	): PlacedTerminalSession | undefined {
		const lastFocusedId = this.deps.lastFocusedTerminalId();
		const lastFocused = lastFocusedId ? this.deps.terminals.sessions[lastFocusedId] : undefined;
		if (lastFocused && accepts(lastFocused)) return lastFocused;
		return this.deps.terminals.orderedSessions.findLast(accepts);
	}

	async reconcile(
		liveTerminalIds: readonly string[],
		options: { deriveLauncher: boolean; executorId?: string },
	): Promise<void> {
		let mobileFallbackId: string | null = null;
		const current = await this.deps.commit((latest) => {
			const live = new Set(
				options.executorId
					? Object.keys(this.deps.terminals.sessions).filter(
							(id) => this.deps.terminals.executorIdFor(id) === options.executorId,
						)
					: liveTerminalIds,
			);
			if (options.executorId) {
				for (const surface of Object.values(latest.surfaces)) {
					if (
						surface.type === 'terminal' &&
						this.deps.terminals.executorIdFor(surface.terminalId) !== options.executorId
					)
						live.add(surface.terminalId);
				}
				for (const id of latest.unplacedTerminalIds)
					if (this.deps.terminals.executorIdFor(id) !== options.executorId) live.add(id);
			}
			for (const terminalId of this.#terminalTerminateRequestIds.keys()) {
				if (
					(!options.executorId ||
						this.deps.terminals.executorIdFor(terminalId) === options.executorId) &&
					!live.has(terminalId)
				)
					this.#terminalTerminateRequestIds.delete(terminalId);
			}
			const mutations: WorkspaceLayoutMutation[] = [];
			const removedSurfaceIds = new Set<string>();
			const survivingTerminalIds = new Set<string>();
			const explicitlyUnplacedTerminalIds = new Set(
				latest.unplacedTerminalIds.filter((terminalId) => live.has(terminalId)),
			);
			for (const terminalId of latest.unplacedTerminalIds) {
				if (!live.has(terminalId)) mutations.push({ type: 'forget-terminal', terminalId });
			}
			for (const surface of Object.values(latest.surfaces)) {
				if (surface.type !== 'terminal') continue;
				if (live.has(surface.terminalId)) {
					survivingTerminalIds.add(surface.terminalId);
					continue;
				}
				mutations.push({ type: 'remove-surface', surfaceId: surface.id });
				removedSurfaceIds.add(surface.id);
			}
			const launcher = latest.surfaces[TERMINAL_LAUNCHER_ID];
			const launcherReserved = Boolean(launcher && this.deps.isSurfaceReserved(launcher.id));
			if (live.size > 0 && launcher && !launcherReserved) {
				mutations.push({ type: 'remove-surface', surfaceId: launcher.id });
				removedSurfaceIds.add(launcher.id);
			} else if (
				live.size === 0 &&
				options.deriveLauncher &&
				!launcher &&
				isCanonicalFirstRunLayout(latest)
			) {
				mutations.push({
					type: 'register-surface',
					surface: { id: TERMINAL_LAUNCHER_ID, type: 'terminal-launcher' },
					windowId: this.deps.layout.defaultWindowId,
				});
			}
			const unrepresentedTerminalIds = [...live].filter(
				(terminalId) =>
					!survivingTerminalIds.has(terminalId) && !explicitlyUnplacedTerminalIds.has(terminalId),
			);
			if (live.size > 0 && survivingTerminalIds.size === 0 && !launcherReserved) {
				for (const terminalId of unrepresentedTerminalIds) {
					mutations.push({
						type: 'register-surface',
						surface: {
							id: terminalSurfaceId(terminalId),
							type: 'terminal',
							terminalId,
						},
						windowId: this.deps.layout.defaultWindowId,
					});
				}
			} else {
				for (const terminalId of unrepresentedTerminalIds) {
					mutations.push({ type: 'unplace-terminal', terminalId });
				}
			}
			if (this.deps.isMobile() && removedSurfaceIds.has(latest.mobileActiveSurfaceId)) {
				const fallback = this.deps.resolveMobileReturn(
					removedSurfaceIds,
					reduceWorkspaceLayout(latest, mutations),
					latest,
				);
				mobileFallbackId = fallback.activeId;
				mutations.push({
					type: 'set-mobile-presentation',
					activeId: fallback.activeId,
					returnStack: fallback.returnStack,
				});
			}
			return mutations;
		});
		if (current && mobileFallbackId) this.deps.present(mobileFallbackId);
	}

	async activateLauncher(windowId: WorkspaceWindowId, executorId?: string): Promise<void> {
		const launcherId = TERMINAL_LAUNCHER_ID;
		if (!this.deps.layout.surface(launcherId) || this.deps.isSurfaceReserved(launcherId)) {
			return;
		}
		this.deps.reservations.add(launcherId);
		try {
			const terminalId = await this.#retryCreate(`launcher:${windowId}`, executorId);
			const surfaceId = terminalSurfaceId(terminalId);
			let current = false;
			try {
				current = await this.deps.commit(
					() => {
						this.#assertRetainedTerminal(terminalId);
						return [
							{
								type: 'replace-surface',
								previousId: launcherId,
								surface: { id: surfaceId, type: 'terminal', terminalId },
							},
							{ type: 'activate-window-tab', windowId, surfaceId },
						];
					},
					{ requiredPublication: true },
				);
			} catch (error) {
				await this.#rollbackUnplaced(terminalId, error);
			}
			if (current) this.deps.present(surfaceId);
		} finally {
			this.deps.reservations.delete(launcherId);
		}
	}

	#hasPendingCreate(requestKey: string): boolean {
		if (this.#terminalCreatePromises.has(requestKey)) return true;
		const requestId = this.#terminalCreateRequestIds.get(requestKey);
		return Boolean(requestId && this.deps.terminals.pendingCreates[requestId]);
	}

	creationExecutorId(windowId: WorkspaceWindowId): string | undefined {
		return this.#windowCreationTarget(windowId)?.executorId;
	}

	#windowCreationTarget(
		windowId: WorkspaceWindowId,
		executorId?: string,
	): TerminalCreationTarget | undefined {
		const window = windowNodeById(this.deps.layout.snapshot.desktopRoot, windowId);
		const activeId = this.deps.isMobile()
			? this.deps.layout.snapshot.mobileActiveSurfaceId
			: window?.tabs.activeId;
		const surface = activeId ? this.deps.layout.surface(activeId) : null;
		if (surface?.type !== 'terminal') return undefined;
		const sourceExecutor = this.deps.terminals.executorIdFor(surface.terminalId);
		const source = this.deps.terminals.sessions[surface.terminalId]?.metadata;
		return {
			executorId: executorId ?? sourceExecutor,
			projectPath:
				source && (!executorId || executorId === sourceExecutor)
					? source.initialWorkingDirectory
					: null,
		};
	}

	#createKey(requestKey: string, executorId?: string, target?: TerminalCreationTarget): string {
		return `${requestKey}:${executorId ?? target?.executorId ?? this.deps.currentProjectExecutorId()}`;
	}

	#retryCreate(
		requestKey: string,
		executorId?: string,
		target?: TerminalCreationTarget,
	): Promise<string> {
		executorId ??= target?.executorId ?? this.deps.currentProjectExecutorId();
		requestKey = this.#createKey(requestKey, executorId, target);
		const pending = this.#terminalCreatePromises.get(requestKey);
		if (pending) return pending;
		const creating = this.#performRetriableCreate(requestKey, executorId, target);
		const tracked = creating.finally(() => {
			if (this.#terminalCreatePromises.get(requestKey) === tracked) {
				this.#terminalCreatePromises.delete(requestKey);
			}
		});
		this.#terminalCreatePromises.set(requestKey, tracked);
		return tracked;
	}

	async #performRetriableCreate(
		requestKey: string,
		executorId?: string,
		target?: TerminalCreationTarget,
	): Promise<string> {
		let requestId = this.#terminalCreateRequestIds.get(requestKey);
		const attempt = requestId ? this.deps.terminals.pendingCreates[requestId] : undefined;
		if (requestId && !attempt) {
			this.#terminalCreateRequestIds.delete(requestKey);
			requestId = undefined;
		}
		requestId ??= createRandomId();
		this.#terminalCreateRequestIds.set(requestKey, requestId);
		try {
			if (attempt) {
				return await this.deps.terminals.create(
					attempt.requestedInitialWorkingDirectory,
					requestId,
					attempt.executorId,
				);
			}
			return await this.#createWithRequestId(requestId, executorId, target);
		} finally {
			if (!this.deps.terminals.pendingCreates[requestId]) {
				this.#terminalCreateRequestIds.delete(requestKey);
			}
		}
	}

	async #createWithRequestId(
		requestId: string,
		executorId?: string,
		captured?: TerminalCreationTarget,
	): Promise<string> {
		const target = captured ?? (await this.deps.resolveCurrentProjectPath(executorId));
		return this.deps.terminals.create(target.projectPath, requestId, target.executorId);
	}

	#assertRetainedTerminal(terminalId: string): void {
		if (!this.deps.terminals.sessions[terminalId])
			throw new Error('Terminal is no longer available');
	}

	#placementResolved(terminalId: string): boolean {
		return (
			Boolean(this.deps.layout.surface(terminalSurfaceId(terminalId))) ||
			this.deps.layout.snapshot.unplacedTerminalIds.includes(terminalId)
		);
	}

	async #requestTermination(terminalId: string): Promise<void> {
		let requestId = this.#terminalTerminateRequestIds.get(terminalId);
		if (!requestId) {
			requestId = createRandomId();
			this.#terminalTerminateRequestIds.set(terminalId, requestId);
		}
		await this.deps.terminals.requestTermination(terminalId, requestId);
	}

	async #requestAndDisposeTermination(terminalId: string): Promise<void> {
		if (!this.#pendingTerminatedTerminalIds.has(terminalId)) {
			await this.#requestTermination(terminalId);
		}
		this.#terminalTerminateRequestIds.delete(terminalId);
		this.deps.terminals.disposeTerminatedSession(terminalId);
	}

	async #rollbackUnplaced(terminalId: string, placementError: unknown): Promise<never> {
		if (!this.deps.terminals.sessions[terminalId] || this.#placementResolved(terminalId))
			throw placementError;
		try {
			await this.#requestTermination(terminalId);
			this.deps.terminals.disposeTerminatedSession(terminalId);
			this.#terminalTerminateRequestIds.delete(terminalId);
		} catch (cleanupError) {
			throw new AggregateError(
				[placementError, cleanupError],
				`Failed to place or terminate terminal ${terminalId}`,
				{ cause: cleanupError },
			);
		}
		throw placementError;
	}
}
