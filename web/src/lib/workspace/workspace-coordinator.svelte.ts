import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { ForkOpenPlacementPreference } from '$lib/stores/local-settings.svelte.js';
import { SvelteSet } from 'svelte/reactivity';
import type {
	WorkspaceFiles,
	WorkspaceSingletons,
	WorkspaceWorkflows,
	WorkspaceTerminals,
} from './workspace-resource-ports.js';
import type { WorkspaceContextStore } from './workspace-context.svelte.js';
import { resolveProjectPath, type ProjectResolver } from './workspace-project-path-resolution.js';
import {
	chatViewSurfaceId,
	fileSurfaceId,
	type ChatViewSurfaceId,
	type DesktopPlacement,
	type FocusOwner,
	type PortableSingletonKind,
	type PresentationHostId,
	type WorkspaceLayoutMutation,
	type WorkspaceLayoutSnapshot,
	type WorkspacePartitionId,
	type WorkspaceWindowEdge,
	type WorkflowSurfaceDescriptor,
	type WorkspaceWindowId,
} from './surface-types.js';
import { collectWindowNodes, windowNodeById } from './window-tree.js';
import { reduceWorkspaceLayout } from './workspace-layout.svelte.js';
import { createRandomId } from '$lib/utils/random-id.js';
import {
	WorkspaceTransitionArbiter,
	type WorkspaceMutationPlan,
} from './workspace-transition-arbiter.js';
import type { WorkspaceInteractionGate } from './workspace-interaction-gate.svelte.js';
import type { TransientLayerRegistry } from './transient-layers.svelte.js';
import type {
	FilePlacementPort,
	FilePlacementResult,
} from '$lib/files/sessions/file-session-registry.svelte.js';
import type { GitMutationCoordinator } from '$lib/git/surface/git-mutations.svelte.js';
import type { BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
import type { WorkspaceBrowserTabs } from './workspace-resource-ports.js';
import type { SurfaceFrameRegistry } from './surface-frame-registry.js';
import { FileDialogCoordinator } from './file-dialog-coordinator.js';
import { TerminalPlacementService } from './terminal-placement-service.js';
import { SingletonPlacementService } from './singleton-placement-service.js';
import { BrowserPlacementService } from './browser-placement-service.js';
import type { WorkspaceCommitOptions } from './workspace-commit.js';
import type { ChatSurfaceTransferPort } from './chat-surface-transfer.js';
import { WorkspacePresentationController } from './workspace-presentation-controller.svelte.js';
import { WorkspaceTabMovementService } from './workspace-tab-movement-service.js';
import { WorkspaceWindowDestructionService } from './workspace-window-destruction-service.js';
import {
	disposeClosedSurface,
	prepareSurfaceClose,
	type CloseLease,
	type SurfaceCloseGuardRequest,
} from './workspace-surface-lifecycle.js';
import { finalRunSlotWindow, planConversationClose } from './workspace-conversation-close.js';
import {
	type DelegatePlacement,
	WorkspaceChatPlacementService,
} from './workspace-chat-placement.js';
import {
	type OwningRunPlacement,
	WorkspaceRunPlacementService,
} from './workspace-run-placement.js';
import {
	clampWorkspacePartitionRatio,
	mapWorkspaceSplitAdmissions,
	type WorkspaceHostSize,
	type WorkspaceWindowsFitResolver,
	type WorkspacePartitionRatioBounds,
	type WorkspacePartitionRatioBoundsResolver,
	type WorkspaceSplitAdmission,
	type WorkspaceSplitAdmissions,
	type WorkspaceSplitAdmissionResolver,
} from './window-geometry-policy.js';
import {
	requireWorkspaceNewWindowEdge,
	WorkspaceSplitBlockedError,
} from './workspace-split-blocked-error.js';

export interface WorkspaceCoordinatorDeps {
	arbiter: WorkspaceTransitionArbiter;
	terminals: WorkspaceTerminals;
	workspaceContext: Pick<WorkspaceContextStore, 'currentTarget' | 'current'>;
	projectResolution: ProjectResolver;
	appShell: Pick<AppShellStore, 'isMobile' | 'requestComposerFocus'>;
	workspaceInteractionGate: WorkspaceInteractionGate;
	transientLayers: TransientLayerRegistry;
	files: WorkspaceFiles;
	workflows: WorkspaceWorkflows;
	singletons: WorkspaceSingletons;
	gitMutations?: Pick<GitMutationCoordinator, 'pendingCount'>;
	browserTabs?: WorkspaceBrowserTabs;
	surfaceFrames?: SurfaceFrameRegistry;
	resolveSplitAdmission: WorkspaceSplitAdmissionResolver;
	windowsFitHost: WorkspaceWindowsFitResolver;
	getHostSize(): WorkspaceHostSize | null;
	resolvePartitionRatioBounds: WorkspacePartitionRatioBoundsResolver;
	onLayoutChanged?(snapshot: WorkspaceLayoutSnapshot): void;
	onTerminalLauncherDismissed?(): void;
	getRouteIdentity(): string;
}

export class WorkspaceCoordinator implements FilePlacementPort {
	readonly #deps: WorkspaceCoordinatorDeps;
	#reservedSurfaceIds = new SvelteSet<string>();
	#reservedWindowIds = new SvelteSet<WorkspaceWindowId>();
	readonly #presentation: WorkspacePresentationController;
	readonly #fileDialog: FileDialogCoordinator;
	readonly #terminalPlacement: TerminalPlacementService;
	readonly #singletonPlacement: SingletonPlacementService;
	readonly #browserPlacement: BrowserPlacementService;
	readonly #tabMovement: WorkspaceTabMovementService;
	readonly #windowDestruction: WorkspaceWindowDestructionService;
	readonly #chatPlacement: WorkspaceChatPlacementService;
	readonly #runPlacement: WorkspaceRunPlacementService;
	closeGuardRequest = $state<SurfaceCloseGuardRequest | null>(null);
	#closeGuardResolve: ((confirmed: boolean) => void) | null = null;

	constructor(deps: WorkspaceCoordinatorDeps) {
		this.#deps = deps;
		this.#presentation = new WorkspacePresentationController({
			arbiter: deps.arbiter,
			terminals: deps.terminals,
			workspaceContext: deps.workspaceContext,
			appShell: deps.appShell,
			workspaceInteractionGate: deps.workspaceInteractionGate,
			transientLayers: deps.transientLayers,
			files: deps.files,
			workflows: deps.workflows,
			singletons: deps.singletons,
			surfaceFrames: deps.surfaceFrames,
			onLayoutChanged: deps.onLayoutChanged,
			getRouteIdentity: deps.getRouteIdentity,
		});
		const commit = (mutations: WorkspaceMutationPlan, options?: WorkspaceCommitOptions) =>
			this.#presentation.commit(mutations, options);
		this.#singletonPlacement = new SingletonPlacementService({
			presentation: this.#presentation,
			surfaceReservations: this.#reservedSurfaceIds,
			windowReservations: this.#reservedWindowIds,
			cancelBeforeInertTransition: () =>
				deps.workspaceInteractionGate.cancelBeforeInertTransition(),
			resolveSplitAdmission: deps.resolveSplitAdmission,
			resolveWindowId: (snapshot, preferred) => this.#resolveWindowId(snapshot, preferred),
		});
		this.#tabMovement = new WorkspaceTabMovementService({
			layout: deps.arbiter.layout,
			surfaceReservations: this.#reservedSurfaceIds,
			windowReservations: this.#reservedWindowIds,
			isMobile: () => this.isMobile,
			cancelWorkspaceDrag: () => {
				deps.workspaceInteractionGate.cancelBeforeInertTransition();
				this.#presentation.cancelPendingWindowPointerInteraction();
			},
			commitWithPresentationTarget: (mutations, resolveTarget, options) =>
				this.#presentation.commitWithPresentationTarget(mutations, resolveTarget, options),
			resolveSplitAdmission: deps.resolveSplitAdmission,
			currentWindowId: () => this.currentWindowId,
			present: (surfaceId) => this.#presentation.presentSurface(surfaceId),
		});
		this.#chatPlacement = new WorkspaceChatPlacementService({
			surfaceReservations: this.#reservedSurfaceIds,
			windowReservations: this.#reservedWindowIds,
			isMobile: () => this.isMobile,
			lastFocusedWindowId: () => this.#presentation.lastFocusedWindowId,
			resolveWindowId: (snapshot, preferredWindowId) =>
				this.#resolveWindowId(snapshot, preferredWindowId),
			commit: (mutations) => this.#presentation.commit(mutations),
			commitWithPresentationTarget: (mutations, resolveTarget, options) =>
				this.#presentation.commitWithPresentationTarget(mutations, resolveTarget, options),
			prepareChatSurfaceTransfer: (transfer) =>
				this.#tabMovement.prepareChatSurfaceTransfer(transfer),
			resolveSplitAdmission: deps.resolveSplitAdmission,
			windowsFitHost: deps.windowsFitHost,
			present: (surfaceId) => this.#presentation.presentSurface(surfaceId),
		});
		this.#runPlacement = new WorkspaceRunPlacementService({
			layout: deps.arbiter.layout,
			surfaceReservations: this.#reservedSurfaceIds,
			windowReservations: this.#reservedWindowIds,
			isMobile: () => this.isMobile,
			cancelBeforeInertTransition: () =>
				deps.workspaceInteractionGate.cancelBeforeInertTransition(),
			focusSurface: (surfaceId) => this.focusSurface(surfaceId),
			resolveWindowId: (snapshot, preferred) => this.#resolveWindowId(snapshot, preferred),
			commit: (mutations) => this.#presentation.commit(mutations),
			commitWithPresentationTarget: (mutations, resolveTarget, options) =>
				this.#presentation.commitWithPresentationTarget(mutations, resolveTarget, options),
			prepareChatSurfaceTransfer: (transfer) =>
				this.#tabMovement.prepareChatSurfaceTransfer(transfer),
			returnStackForTransient: (surfaceId) => this.#presentation.returnStackForTransient(surfaceId),
			present: (surfaceId) => this.#presentation.presentSurface(surfaceId),
		});
		this.#fileDialog = new FileDialogCoordinator({
			layout: deps.arbiter.layout,
			files: deps.files,
			workspaceInteractionGate: deps.workspaceInteractionGate,
			reservations: this.#reservedSurfaceIds,
			commit,
			isWindowReserved: (windowId) => this.#reservedWindowIds.has(windowId),
			isMobile: () => this.isMobile,
			responsiveGeneration: () => this.#presentation.responsiveGeneration,
			defaultActiveId: () => this.defaultActiveId,
			lastFocusedSurfaceId: () => this.lastFocusedSurfaceId,
			eligibleDesktopReturn: (surfaceId) => this.#presentation.eligibleDesktopReturn(surfaceId),
			present: (surfaceId) => this.#presentation.presentSurface(surfaceId),
			placeOnMobile: (sessionId, surfaceId, publication) =>
				this.#placeFileSessionOnMobile(sessionId, surfaceId, publication),
		});
		this.#terminalPlacement = new TerminalPlacementService({
			layout: deps.arbiter.layout,
			terminals: deps.terminals,
			reservations: this.#reservedSurfaceIds,
			isWindowReserved: (windowId) => this.#reservedWindowIds.has(windowId),
			commit,
			commitDestroyedRemoval: (surfaceId, mutations) =>
				this.#presentation.commitDestroyedRemovals([surfaceId], mutations),
			resolveCurrentProjectPath: (executorId) => resolveProjectPath(deps, executorId),
			currentProjectExecutorId: () => deps.workspaceContext.currentTarget?.executorId ?? 'local',
			isMobile: () => this.isMobile,
			cancelWorkspaceDrag: () => deps.workspaceInteractionGate.cancelBeforeInertTransition(),
			windowOf: (surfaceId) => this.#presentation.windowOf(surfaceId),
			defaultWindowId: () => this.defaultWindowId,
			defaultActiveId: () => this.defaultActiveId,
			lastFocusedSurfaceId: () => this.lastFocusedSurfaceId,
			focusSurface: (surfaceId) => this.focusSurface(surfaceId),
			present: (surfaceId) => this.#presentation.presentSurface(surfaceId),
			resolveMobileReturn: (excluding, snapshot, sourceSnapshot) =>
				this.#presentation.resolveMobileReturn(excluding, snapshot, sourceSnapshot),
			confirmClose: (request) => this.#confirmClose(request),
			clearAttachmentError: (surfaceId) => this.#presentation.clearAttachmentError(surfaceId),
			resolveSplitAdmission: deps.resolveSplitAdmission,
		});
		this.#browserPlacement = new BrowserPlacementService({
			layout: deps.arbiter.layout,
			browserTabs: deps.browserTabs,
			reservations: this.#reservedSurfaceIds,
			isWindowReserved: (windowId) => this.#reservedWindowIds.has(windowId),
			isMobile: () => this.isMobile,
			cancelWorkspaceDrag: () => deps.workspaceInteractionGate.cancelBeforeInertTransition(),
			commit,
			resolveWindowId: (snapshot, preferred) => this.#resolveWindowId(snapshot, preferred),
			returnStackForTransient: (surfaceId) => this.#presentation.returnStackForTransient(surfaceId),
			focusSurface: (surfaceId) => this.focusSurface(surfaceId),
			closeSurface: (surfaceId) => this.closeSurface(surfaceId),
			present: (surfaceId) => this.#presentation.presentSurface(surfaceId),
		});
		this.#windowDestruction = new WorkspaceWindowDestructionService({
			layout: deps.arbiter.layout,
			files: deps.files,
			workflows: deps.workflows,
			singletons: deps.singletons,
			gitMutations: deps.gitMutations,
			surfaceReservations: this.#reservedSurfaceIds,
			windowReservations: this.#reservedWindowIds,
			commitDestroyedRemovals: (surfaceIds, plan) =>
				this.#presentation.commitDestroyedRemovals(surfaceIds, plan),
			confirmClose: (request) => this.#confirmClose(request),
			clearAttachmentError: (surfaceId) => this.#presentation.clearAttachmentError(surfaceId),
			afterTerminalReleased: (terminalId) =>
				this.#terminalPlacement.afterPlacementReleased(terminalId),
			onTerminalLauncherDismissed: deps.onTerminalLauncherDismissed,
			browserTabs: deps.browserTabs,
			present: (surfaceId) => this.#presentation.presentSurface(surfaceId),
		});
	}

	get layout() {
		return this.#presentation.layout;
	}

	get lastFocusedSurfaceId(): string {
		return this.#presentation.lastFocusedSurfaceId;
	}

	set lastFocusedSurfaceId(surfaceId: string) {
		this.#presentation.lastFocusedSurfaceId = surfaceId;
	}

	get focusOwner(): FocusOwner {
		return this.#presentation.focusOwner;
	}

	set focusOwner(owner: FocusOwner) {
		this.#presentation.focusOwner = owner;
	}

	get focusOwnerRevision(): number {
		return this.#presentation.focusOwnerRevision;
	}

	get isMobile(): boolean {
		return this.#presentation.isMobile;
	}

	get defaultActiveId(): string {
		return this.#presentation.defaultActiveId;
	}

	get defaultWindowId(): WorkspaceWindowId {
		return this.#presentation.defaultWindowId;
	}

	get currentWindowId(): WorkspaceWindowId {
		return this.#presentation.currentWindowId;
	}

	get focusedChatId(): string | null {
		return this.#presentation.focusedChatId;
	}

	get currentChatSurfaceId(): `chat-view:${WorkspaceWindowId}` {
		const mobileSurface = this.layout.snapshot.surfaces[this.layout.snapshot.mobileActiveSurfaceId];
		if (this.isMobile && mobileSurface?.type === 'chat') return mobileSurface.id;
		return chatViewSurfaceId(this.currentWindowId);
	}

	get composerAnchorSurfaceId(): ChatViewSurfaceId | null {
		return this.#presentation.composerAnchorSurfaceId;
	}

	get lastFocusedWindowId(): WorkspaceWindowId {
		return this.#resolveWindowId(this.layout.snapshot, this.#presentation.lastFocusedWindowId);
	}

	get windowCount(): number {
		return collectWindowNodes(this.layout.snapshot.desktopRoot).length;
	}

	registerChatSurfaceTransferPort(port: ChatSurfaceTransferPort): () => void {
		return this.#tabMovement.registerChatSurfaceTransferPort(port);
	}

	resolveSplitAdmission(
		targetWindowId: WorkspaceWindowId,
		edge: WorkspaceWindowEdge,
		movingSurfaceId?: string,
	): WorkspaceSplitAdmission | null {
		return this.#deps.resolveSplitAdmission(this.layout.snapshot, {
			targetWindowId,
			edge,
			movingSurfaceId,
		});
	}

	resolveSplitAdmissions(
		targetWindowId: WorkspaceWindowId,
		movingSurfaceId?: string,
	): WorkspaceSplitAdmissions {
		return mapWorkspaceSplitAdmissions((edge) =>
			this.resolveSplitAdmission(targetWindowId, edge, movingSurfaceId),
		);
	}

	resolvePartitionRatioBounds(
		partitionId: WorkspacePartitionId,
	): WorkspacePartitionRatioBounds | null {
		return (
			this.#deps.resolvePartitionRatioBounds(this.layout.snapshot, partitionId)?.bounds ?? null
		);
	}

	get isChatPresented(): boolean {
		return this.#presentation.isChatPresented;
	}

	get isChatInteractive(): boolean {
		return this.#presentation.isChatInteractive;
	}

	isSurfacePresented(surfaceId: string): boolean {
		return this.#presentation.isSurfacePresented(surfaceId);
	}

	windowOf(surfaceId: string): WorkspaceWindowId | null {
		return this.#presentation.windowOf(surfaceId);
	}
	frameVersion(surfaceId: string): number {
		return this.#presentation.frameVersion(surfaceId);
	}

	get attachmentErrors(): Readonly<Record<string, string>> {
		return this.#presentation.attachmentErrors;
	}

	isSurfaceCloseBlocked(surfaceId: string): boolean {
		const slotWindowId = finalRunSlotWindow(this.layout.snapshot, surfaceId);
		if (slotWindowId === null) return this.#windowDestruction.isSurfaceBlocked(surfaceId);
		return this.#reservedSurfaceIds.has(surfaceId) || this.#reservedWindowIds.has(slotWindowId);
	}

	isWindowCloseBlocked(windowId: WorkspaceWindowId): boolean {
		return this.windowCount === 1 || this.#windowDestruction.isWindowBlocked(windowId);
	}

	isOtherTabsCloseBlocked(windowId: WorkspaceWindowId, surfaceId: string): boolean {
		return this.#windowDestruction.isOtherTabsBlocked(windowId, surfaceId);
	}

	isOtherWindowsCloseBlocked(windowId: WorkspaceWindowId): boolean {
		return this.#windowDestruction.isOtherWindowsBlocked(windowId);
	}

	noteSurfaceFocus(surfaceId: string): void {
		this.#presentation.noteSurfaceFocus(surfaceId);
	}

	noteChatListFocus(): void {
		this.#presentation.noteChatListFocus();
	}

	noteWindowChromeFocus(windowId: WorkspaceWindowId, surfaceId: string): void {
		this.#presentation.noteWindowChromeFocus(windowId, surfaceId);
	}

	beginWindowPointerInteraction(windowId: WorkspaceWindowId, pointerId: number): void {
		this.#presentation.beginWindowPointerInteraction(windowId, pointerId);
	}

	commitWindowPointerInteraction(windowId: WorkspaceWindowId): void {
		this.#presentation.commitWindowPointerInteraction(windowId);
	}

	releaseWindowPointerInteraction(windowId: WorkspaceWindowId, pointerId: number): void {
		this.#presentation.releaseWindowPointerInteraction(windowId, pointerId);
	}

	cancelWindowPointerInteraction(windowId: WorkspaceWindowId, pointerId: number): void {
		this.#presentation.cancelWindowPointerInteraction(windowId, pointerId);
	}

	cancelPendingWindowPointerInteraction(): void {
		this.#presentation.cancelPendingWindowPointerInteraction();
	}

	fitWindowsToHost(getHostSize: () => WorkspaceHostSize | null): Promise<boolean> {
		return this.#tabMovement.fitToHost(getHostSize);
	}

	activateWindow(windowId: WorkspaceWindowId): void {
		this.#presentation.activateWindow(windowId);
	}

	async focusChat(): Promise<void> {
		await this.#presentation.focusChat();
	}

	async focusSurface(surfaceId: string): Promise<void> {
		await this.#presentation.focusSurface(surfaceId, this.#reservedSurfaceIds);
	}

	focusPreviousTabInFocusedWindow(owner: FocusOwner = this.focusOwner): boolean {
		return this.#presentation.focusPreviousTab(
			owner,
			(surfaceId) => void this.focusSurface(surfaceId),
		);
	}

	focusNextTabInFocusedWindow(owner: FocusOwner = this.focusOwner): boolean {
		return this.#presentation.focusNextTab(owner, (surfaceId) => void this.focusSurface(surfaceId));
	}

	cycleWindowFocus(owner: FocusOwner = this.focusOwner): void {
		this.#presentation.cycleWindowFocus(owner, (windowId) => {
			if (this.#reservedWindowIds.has(windowId)) return false;
			const activeSurfaceId = windowNodeById(this.layout.snapshot.desktopRoot, windowId)?.tabs
				.activeId;
			if (!activeSurfaceId || this.#reservedSurfaceIds.has(activeSurfaceId)) return false;
			this.activateWindow(windowId);
			return true;
		});
	}

	async showChatInCurrentWindow(chatId: string): Promise<ChatViewSurfaceId> {
		return this.#chatPlacement.showInCurrentWindow(chatId, this.currentWindowId);
	}

	tileChats(chatIds: readonly string[]): Promise<number> {
		this.#deps.workspaceInteractionGate.cancelBeforeInertTransition();
		this.#presentation.cancelPendingWindowPointerInteraction();
		return this.#chatPlacement.tileChats(chatIds, this.#deps.getHostSize);
	}

	async showChatInWindow(chatId: string, windowId: WorkspaceWindowId): Promise<ChatViewSurfaceId> {
		return this.#chatPlacement.showInWindow(chatId, windowId);
	}

	readonly openDelegate = (request: DelegatePlacement) => this.#chatPlacement.openDelegate(request);

	swapChatIntoWindow(chatId: string, windowId: WorkspaceWindowId, expectedChatId: string) {
		return this.#chatPlacement.swapIntoWindow(chatId, windowId, expectedChatId);
	}

	async openChatInNewWindow(
		chatId: string,
		targetWindowId?: WorkspaceWindowId,
		edge: WorkspaceWindowEdge = 'right',
	): Promise<WorkspaceWindowId> {
		return this.#chatPlacement.openInNewWindow(chatId, targetWindowId, edge);
	}

	openForkedChat(chatId: string, sourceChatId: string, placement: ForkOpenPlacementPreference) {
		return this.#chatPlacement.openFork(chatId, sourceChatId, placement);
	}

	async openChatBeside(
		chatId: string,
		targetWindowId?: WorkspaceWindowId,
		edge: WorkspaceWindowEdge = 'right',
	): Promise<WorkspaceWindowId> {
		return this.#chatPlacement.openBeside(chatId, targetWindowId, edge);
	}

	clearDeletedChat(chatId: string): Promise<void> {
		return this.#chatPlacement.clearDeletedChat(chatId);
	}

	async openTicket(id: string): Promise<void> {
		await this.openSingletonAsTab('tickets', this.currentWindowId);
		this.#deps.singletons.tickets().select(id);
	}

	openSingletonAsTab(kind: PortableSingletonKind, windowId: WorkspaceWindowId): Promise<void> {
		if (kind === 'workflows') {
			this.#deps.workflows.showLibrary();
			return Promise.resolve();
		}
		return this.#singletonPlacement.openAsTab(kind, windowId);
	}

	openSingletonInNewWindow(
		kind: PortableSingletonKind,
		anchorWindowId?: WorkspaceWindowId,
	): Promise<void> {
		if (kind === 'workflows') {
			this.#deps.workflows.showLibrary();
			return Promise.resolve();
		}
		return this.#singletonPlacement.openInNewWindow(kind, anchorWindowId);
	}

	openSingleton(kind: PortableSingletonKind): Promise<void> {
		if (kind === 'workflows') {
			this.#deps.workflows.showLibrary();
			return Promise.resolve();
		}
		return this.#singletonPlacement.open(kind);
	}

	openBrowserTab(tab: BrowserTabRef, windowId = this.currentWindowId): Promise<void> {
		return this.#browserPlacement.open(tab, windowId);
	}

	createBrowserTab(executorId: string, windowId = this.currentWindowId): Promise<BrowserTabRef> {
		return this.#browserPlacement.create(executorId, windowId);
	}

	closeBrowserTab(tab: BrowserTabRef): Promise<void> {
		return this.#browserPlacement.close(tab);
	}

	moveTabToWindow(
		surfaceId: string,
		destinationWindowId: WorkspaceWindowId,
		index?: number,
	): Promise<void> {
		return this.#tabMovement.moveToWindow(surfaceId, destinationWindowId, index);
	}

	moveTabToNewWindow(
		surfaceId: string,
		targetWindowId: WorkspaceWindowId,
		edge: WorkspaceWindowEdge,
	): Promise<void> {
		return this.#tabMovement.moveToNewWindow(surfaceId, targetWindowId, edge);
	}

	async setPartitionRatio(partitionId: WorkspacePartitionId, ratio: number): Promise<void> {
		await this.#presentation.commit((latest) => {
			const resolved = this.#deps.resolvePartitionRatioBounds(latest, partitionId);
			if (!resolved) return [];
			const next = clampWorkspacePartitionRatio(ratio, resolved.bounds);
			if (next === resolved.currentRatio) return [];
			return [{ type: 'set-partition-ratio', partitionId, ratio: next }];
		});
	}

	async closeSurface(surfaceId: string): Promise<boolean> {
		const surface = this.layout.surface(surfaceId);
		if (!surface || this.isSurfaceCloseBlocked(surfaceId)) return false;
		const ownedFocus =
			this.focusOwner.kind !== 'chat-list' && this.focusOwner.surfaceId === surfaceId;
		this.#reservedSurfaceIds.add(surfaceId);
		const lifecycle = {
			files: this.#deps.files,
			workflows: this.#deps.workflows,
			singletons: this.#deps.singletons,
			confirmClose: (request: NonNullable<WorkspaceCoordinator['closeGuardRequest']>) =>
				this.#confirmClose(request),
			clearAttachmentError: (id: string) => this.#presentation.clearAttachmentError(id),
			onTerminalLauncherDismissed: this.#deps.onTerminalLauncherDismissed,
			browserTabs: this.#deps.browserTabs,
		};
		let lease: CloseLease | null = null;
		try {
			const preparation = prepareSurfaceClose(lifecycle, [surface]);
			lease = preparation instanceof Promise ? await preparation : preparation;
			if (!lease) return false;
			const { canPublish } = lease;
			const sourceWindowId = this.#presentation.windowOf(surfaceId);
			const wasDialog = this.layout.snapshot.dialogFileSurfaceId === surfaceId;
			const dialogReturnSurfaceId = wasDialog ? this.#fileDialog.returnSurfaceId : null;
			let mobileFallbackId: string | null = null;
			let emptyChatSurfaceId: string | null = null;
			let removalBlocked = false;
			const removalPlan = (latest: WorkspaceLayoutSnapshot): WorkspaceLayoutMutation[] => {
				if (!latest.surfaces[surfaceId]) return [];
				const plan = canPublish() ? planConversationClose(latest, surface) : null;
				if (!plan) {
					removalBlocked = true;
					return [];
				}
				emptyChatSurfaceId = plan.emptyChatSurfaceId;
				const mutations = [...plan.mutations];
				if (this.isMobile && latest.mobileActiveSurfaceId === surfaceId) {
					const fallback = this.#presentation.resolveMobileReturn(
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
			};
			const current =
				surface.type === 'terminal'
					? await this.#presentation.commit(removalPlan)
					: await this.#presentation.commitDestroyedRemovals([surfaceId], removalPlan);
			if (removalBlocked) return false;
			if (wasDialog) this.#fileDialog.clearReturnSurface();
			const disposal = disposeClosedSurface(lifecycle, surface);
			if (disposal) await disposal;
			if (!current) return true;
			const shouldRestorePresentation = ownedFocus || wasDialog || mobileFallbackId !== null;
			if (!shouldRestorePresentation) return true;
			const sourceWindowActive = sourceWindowId
				? windowNodeById(this.layout.snapshot.desktopRoot, sourceWindowId)?.tabs.activeId
				: null;
			const fallbackSurfaceId =
				mobileFallbackId ??
				(wasDialog ? this.#presentation.eligibleDesktopReturn(dialogReturnSurfaceId) : null) ??
				sourceWindowActive ??
				this.defaultActiveId;
			if (fallbackSurfaceId === emptyChatSurfaceId) {
				this.#presentation.presentSurface(fallbackSurfaceId);
				return true;
			}
			this.lastFocusedSurfaceId = fallbackSurfaceId;
			this.#presentation.focusPresentedSurface(fallbackSurfaceId);
			return true;
		} finally {
			lease?.release();
			this.#reservedSurfaceIds.delete(surfaceId);
			if (surface.type === 'terminal') {
				await this.#terminalPlacement.afterPlacementReleased(surface.terminalId);
			}
		}
	}

	async closeWindow(windowId: WorkspaceWindowId): Promise<boolean> {
		return this.#windowDestruction.close(windowId);
	}

	closeOtherTabs(windowId: WorkspaceWindowId, surfaceId: string): Promise<boolean> {
		return this.#windowDestruction.closeOtherTabs(windowId, surfaceId);
	}

	async closeOtherWindows(windowId: WorkspaceWindowId): Promise<boolean> {
		return this.#windowDestruction.closeOthers(windowId);
	}

	async toggleWindowFullscreen(
		windowId: WorkspaceWindowId = this.layout.snapshot.fullscreenWindowId ?? this.currentWindowId,
	): Promise<void> {
		if (this.layout.snapshot.fullscreenWindowId === windowId) {
			await this.exitWindowFullscreen(windowId);
		} else {
			await this.enterWindowFullscreen(windowId);
		}
	}

	async enterWindowFullscreen(windowId: WorkspaceWindowId): Promise<boolean> {
		if (this.isMobile) return false;
		if (this.layout.snapshot.fullscreenWindowId === windowId) return true;
		this.#deps.workspaceInteractionGate.cancelBeforeInertTransition();
		let applied = false;
		const current = await this.#presentation.commit((latest) => {
			if (!windowNodeById(latest.desktopRoot, windowId)) return [];
			applied = true;
			return [{ type: 'set-fullscreen-window', windowId }];
		});
		if (!applied) return false;
		if (current) {
			const activeId = windowNodeById(this.layout.snapshot.desktopRoot, windowId)?.tabs.activeId;
			if (activeId) this.#presentation.presentSurface(activeId);
		}
		return true;
	}

	async exitWindowFullscreen(windowId: WorkspaceWindowId): Promise<void> {
		if (this.isMobile || this.layout.snapshot.fullscreenWindowId !== windowId) return;
		const current = await this.#presentation.commit((latest) =>
			latest.fullscreenWindowId === windowId
				? [{ type: 'set-fullscreen-window', windowId: null }]
				: [],
		);
		if (current) {
			const activeId = windowNodeById(this.layout.snapshot.desktopRoot, windowId)?.tabs.activeId;
			if (activeId) this.#presentation.presentSurface(activeId);
		}
	}

	async terminateTerminalSession(terminalId: string): Promise<boolean> {
		return this.#terminalPlacement.terminate(terminalId);
	}

	resolveCloseGuard(confirmed: boolean): void {
		const resolve = this.#closeGuardResolve;
		this.#closeGuardResolve = null;
		this.closeGuardRequest = null;
		resolve?.(confirmed);
	}

	async placeFileSession(
		sessionId: string,
		target?: DesktopPlacement,
		publication?: { publish(): void; rollback(): void },
	): Promise<FilePlacementResult> {
		const surfaceId = fileSurfaceId(sessionId);
		const surface = { id: surfaceId, type: 'file' as const, fileSessionId: sessionId };
		if (this.layout.surface(surfaceId)) {
			publication?.publish();
			await this.focusFileSession(sessionId);
			return 'placed';
		}
		if (this.isMobile) return this.#placeFileSessionOnMobile(sessionId, surfaceId, publication);
		const destination = target ?? { type: 'dialog' as const };
		if (destination.type === 'dialog') return this.#fileDialog.placeNew(sessionId, publication);
		this.#deps.workspaceInteractionGate.cancelBeforeInertTransition();
		if (destination.type === 'new-window') {
			const newWindowId = `window-${createRandomId()}` as WorkspaceWindowId;
			const partitionId = `partition-${createRandomId()}` as WorkspacePartitionId;
			const current = await this.#presentation.commit(
				(latest) => {
					const anchor = this.#resolveWindowId(latest, destination.anchorWindowId);
					if (this.#reservedWindowIds.has(anchor)) return [];
					const edge = requireWorkspaceNewWindowEdge(
						this.#deps.resolveSplitAdmission,
						latest,
						anchor,
					);
					if (!edge) return [];
					return [
						{
							type: 'register-surface-in-new-window',
							surface,
							targetWindowId: anchor,
							edge,
							newWindowId,
							partitionId,
						},
					];
				},
				{ publication },
			);
			if (!this.layout.surface(surfaceId))
				throw new Error(`File surface was not placed: ${surfaceId}`);
			if (current) this.#presentation.presentSurface(surfaceId);
			return 'placed';
		}
		const current = await this.#presentation.commit(
			(latest) => {
				const windowId = this.#resolveWindowId(latest, destination.windowId);
				if (this.#reservedWindowIds.has(windowId)) return [];
				return [
					{
						type: 'register-surface',
						surface,
						windowId,
					},
					{ type: 'activate-window-tab' as const, windowId, surfaceId },
				];
			},
			{ publication },
		);
		if (!this.layout.surface(surfaceId))
			throw new Error(`File surface was not placed: ${surfaceId}`);
		if (current) this.#presentation.presentSurface(surfaceId);
		return 'placed';
	}

	async openWorkflowSurface(
		surface: WorkflowSurfaceDescriptor,
		windowId: WorkspaceWindowId = this.currentWindowId,
	): Promise<void> {
		return this.#runPlacement.openWorkflowSurface(surface, windowId);
	}

	readonly openOwningRun = (request: OwningRunPlacement) =>
		this.#runPlacement.openOwningRun(request);

	async focusFileSession(sessionId: string): Promise<void> {
		const surfaceId = fileSurfaceId(sessionId);
		if (this.layout.snapshot.dialogFileSurfaceId === surfaceId) {
			this.#presentation.presentSurface(surfaceId);
			return;
		}
		if (this.layout.snapshot.mobileOnlySurfaceIds.includes(surfaceId) || this.isMobile) {
			this.#deps.workspaceInteractionGate.cancelBeforeInertTransition();
			const returnStack = this.#presentation.returnStackForTransient(surfaceId);
			const current = await this.#presentation.commit([
				{ type: 'set-mobile-presentation', activeId: surfaceId, returnStack },
			]);
			if (current) this.#presentation.presentSurface(surfaceId);
			return;
		}
		await this.focusSurface(surfaceId);
	}

	async moveDialogFileToWindow(destinationWindowId: WorkspaceWindowId): Promise<void> {
		await this.#fileDialog.moveToWindow(destinationWindowId);
	}

	async createTerminal(
		windowId: WorkspaceWindowId = this.defaultWindowId,
		requestKey?: string,
		executorId?: string,
	): Promise<string> {
		return this.#terminalPlacement.create(windowId, requestKey, executorId);
	}

	get terminalCreationExecutorId(): string {
		return this.terminalCreationExecutorIdFor(this.currentWindowId);
	}

	terminalCreationExecutorIdFor(windowId: WorkspaceWindowId): string {
		const terminalExecutor = this.#terminalPlacement.creationExecutorId(windowId);
		if (terminalExecutor) return terminalExecutor;
		return this.#deps.workspaceContext.currentTarget?.executorId ?? 'local';
	}

	get browserCreationExecutorId(): string {
		return this.#deps.workspaceContext.currentTarget?.executorId ?? 'local';
	}

	async createTerminalInNewWindow(
		anchorWindowId?: WorkspaceWindowId,
		requestKey?: string,
		executorId?: string,
	): Promise<string> {
		if (this.isMobile)
			return this.#terminalPlacement.create(this.defaultWindowId, requestKey, executorId);
		return this.#terminalPlacement.createInNewWindow(
			anchorWindowId ?? this.lastFocusedWindowId,
			requestKey,
			executorId,
		);
	}

	async createTerminalInAvailableSpace(requestKey?: string, executorId?: string): Promise<string> {
		try {
			return await this.createTerminalInNewWindow(this.currentWindowId, requestKey, executorId);
		} catch (error) {
			if (!(error instanceof WorkspaceSplitBlockedError)) throw error;
			return this.createTerminal(this.currentWindowId, requestKey, executorId);
		}
	}

	async createTerminalReplacing(
		currentTerminalId: string,
		requestKey?: string,
		executorId?: string,
	): Promise<string> {
		return this.#terminalPlacement.createReplacing(currentTerminalId, requestKey, executorId);
	}

	async openTerminalSession(
		terminalId: string,
		preferredWindowId: WorkspaceWindowId = this.defaultWindowId,
	): Promise<void> {
		await this.#terminalPlacement.open(terminalId, preferredWindowId);
	}

	async switchTerminalSurface(currentTerminalId: string, nextTerminalId: string): Promise<void> {
		await this.#terminalPlacement.switch(currentTerminalId, nextTerminalId);
	}

	async handleTerminalSessionTerminated(terminalId: string): Promise<void> {
		await this.#terminalPlacement.handleTerminated(terminalId);
	}

	async focusMostRecentTerminalOrCreate(
		preferredWindowId: WorkspaceWindowId = this.defaultWindowId,
	): Promise<void> {
		await this.#terminalPlacement.focusMostRecentOrCreate(preferredWindowId);
	}

	async enterMobilePresentation(): Promise<void> {
		await this.#presentation.enterMobilePresentation();
	}

	async exitMobilePresentation(): Promise<void> {
		await this.#presentation.exitMobilePresentation();
	}

	async focusMobileSingleton(kind: PortableSingletonKind): Promise<void> {
		if (kind === 'workflows') return this.#deps.workflows.showLibrary();
		await this.#presentation.focusMobileSingleton(kind);
	}

	async mobileBack(): Promise<void> {
		await this.#presentation.mobileBack();
	}

	async retryPresentation(surfaceId: string, host: PresentationHostId): Promise<void> {
		await this.#presentation.retryPresentation(surfaceId, host);
	}

	async reconcileTerminals(
		liveTerminalIds: readonly string[],
		options: { deriveLauncher: boolean; executorId?: string },
	): Promise<void> {
		await this.#terminalPlacement.reconcile(liveTerminalIds, options);
	}

	async activateTerminalLauncher(windowId: WorkspaceWindowId, executorId?: string): Promise<void> {
		await this.#terminalPlacement.activateLauncher(windowId, executorId);
	}

	#confirmClose(request: NonNullable<WorkspaceCoordinator['closeGuardRequest']>): Promise<boolean> {
		if (this.#closeGuardResolve) return Promise.resolve(false);
		return new Promise<boolean>((resolve) => {
			this.#deps.transientLayers.open('main-inert', () => {
				this.#closeGuardResolve = resolve;
				this.closeGuardRequest = request;
			});
		});
	}

	async #placeFileSessionOnMobile(
		sessionId: string,
		surfaceId: string,
		publication?: { publish(): void; rollback(): void },
	): Promise<FilePlacementResult> {
		this.#deps.workspaceInteractionGate.cancelBeforeInertTransition();
		const returnStack = this.#presentation.returnStackForTransient(surfaceId);
		const current = await this.#presentation.commit(
			[
				{
					type: 'register-surface',
					surface: { id: surfaceId, type: 'file', fileSessionId: sessionId },
				},
				{ type: 'set-mobile-presentation', activeId: surfaceId, returnStack },
			],
			{ publication },
		);
		if (current) this.#presentation.presentSurface(surfaceId);
		return 'placed';
	}

	#resolveWindowId(
		snapshot: WorkspaceLayoutSnapshot,
		preferredWindowId: WorkspaceWindowId | null | undefined,
	): WorkspaceWindowId {
		for (const candidate of [preferredWindowId, this.#presentation.lastFocusedWindowId]) {
			if (
				candidate &&
				windowNodeById(snapshot.desktopRoot, candidate) &&
				!this.#reservedWindowIds.has(candidate)
			)
				return candidate;
		}
		const first = collectWindowNodes(snapshot.desktopRoot).find(
			(workspaceWindow) => !this.#reservedWindowIds.has(workspaceWindow.id),
		);
		if (!first) throw new Error('Workspace has no destination window');
		return first.id;
	}
}
