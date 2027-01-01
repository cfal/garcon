import { sourceEditorSettings } from '$lib/files/editor/preference-definitions.js';
import { DisposalStack } from './disposal-stack.js';
import * as m from '$lib/paraglide/messages.js';
import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { FileRendererMode } from '$lib/files/sessions/file-view-session.svelte.js';
import type { GhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import { GitQuickSummaryStore } from '$lib/git/surface/git-quick-summary.svelte.js';
import { gitProjectInvalidations } from '$lib/git/surface/git-project-invalidation.svelte.js';
import { GitMutationCoordinator } from '$lib/git/surface/git-mutations.svelte.js';
import { GitBranchSelectorState } from '$lib/git/targets/git-branch-selector-state.svelte.js';
import { GitReviewDisplaySettingsStore } from '$lib/git/review/git-review-display-settings.svelte.js';
import { LocalGitComparisonPreferences } from '$lib/git/review/git-comparison-preferences.js';
import { GitViewLauncher } from '$lib/git/surface/git-view-launcher.js';
import type { FileOpenPlacementPreference } from '$lib/files/sessions/preference-definitions.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import type { NavigationStore } from '$lib/stores/navigation.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { createPullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
import { CommitController } from '$lib/git/commit/commit-controller.svelte.js';
import { SingletonSurfaceRegistry } from '$lib/app/singleton-surfaces.svelte.js';
import { ChatBoardController } from '$lib/chat-board/catalog/chat-board-controller.svelte.js';
import { LocalChatBoardPreferences } from '$lib/chat-board/catalog/local-chat-board-preferences.js';
import { TicketsController } from '$lib/tickets/catalog/tickets-controller.svelte.js';
import type { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub.js';
import type { ChatBoardInvalidationHub } from '$lib/chat-board/catalog/chat-board-invalidation-hub.js';
import { chatBoardApi } from '$lib/api/chat-boards.js';
import { saveText } from '$lib/api/files.js';
import { effectiveExecutorId } from '$shared/executors';
import { TerminalRegistry } from '$lib/terminal/sessions/terminal-registry.svelte.js';
import { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import type { PairedConnectionPort } from '$lib/ws/connection-types.js';
import { createWorkspaceLayoutStore } from '$lib/workspace/workspace-layout.svelte.js';
import { getLocalStorageItem, LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence.js';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
import { parsePersistedWorkspaceLayout } from '$lib/workspace/layout-schema.js';
import { SurfaceFrameRegistry } from '$lib/workspace/surface-frame-registry.js';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import { createWorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
import { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import { WorkspaceDomainBindings } from './workspace-domain-bindings.svelte.js';
import { TerminalLayoutBinding } from '$lib/workspace/terminal-layout-binding.js';
import { WorkspaceLayoutPersistence } from '$lib/workspace/workspace-layout-persistence.js';
import { WorkspaceShortcutDispatcher } from '$lib/workspace/workspace-shortcuts.js';
import { requestNativePaste } from '$lib/native/native-keyboard.js';
import { WorkbenchCommandRegistry } from './workbench-commands.svelte.js';
import { DeletedRunSurfaceCloser } from './deleted-run-surface-closer.js';
import { DirectoryLinkOpener } from './directory-link-opener.js';
import { ProjectBindingRefresh } from './project-binding-refresh.js';
import { FILE_RECOVERY_DEPLOYMENT_ID } from '$lib/files/persistence/file-recovery-identity.js';
import { FileDocumentVisibility } from '$lib/files/sessions/file-document-visibility.js';
import { WorkspaceTransitionArbiter } from '$lib/workspace/workspace-transition-arbiter.js';
import { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import { WorkspaceHostGeometryState } from '$lib/workspace/workspace-host-geometry.svelte.js';
import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
import {
	createPartitionRatioBoundsResolver,
	resolveWorkspaceSplitAdmission,
	workspaceWindowsFitHost,
	type WorkspaceWindowsFitResolver,
	type WorkspaceSplitAdmissionResolver,
} from '$lib/workspace/window-geometry-policy.js';
import { createWorkflowWorkspace } from '$lib/workflows/workflow-workspace-factory.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import {
	isWorkflowSurface,
	singletonSurfaceId,
	type DesktopPlacement,
	type WorkspaceWindowId,
	type PresentationHostId,
	type WorkspaceLayoutReader,
} from '$lib/workspace/surface-types.js';

export function resolveConfiguredFilePlacement(
	settings: LocalSettingsStore,
	mode: FileRendererMode,
	origin: PresentationHostId,
	defaultWindowId: WorkspaceWindowId,
): DesktopPlacement {
	const preference: FileOpenPlacementPreference = (() => {
		switch (mode) {
			case 'code':
				return settings.textEditorOpenPlacement;
			case 'image':
				return settings.imageViewerOpenPlacement;
			case 'markdown':
				return settings.markdownViewerOpenPlacement;
		}
	})();

	const originWindowId: WorkspaceWindowId | null =
		origin === 'mobile' || origin === 'dialog' ? null : origin;
	if (preference === 'dialog') return { type: 'dialog' };
	if (preference === 'new-window') {
		return { type: 'new-window', anchorWindowId: originWindowId ?? defaultWindowId };
	}
	return { type: 'window', windowId: originWindowId ?? defaultWindowId };
}

export interface WorkspaceRootDependencies {
	executors: import('$lib/executors/executors-store.svelte.js').ExecutorsStore;
	appShell: AppShellStore;
	chatSessions: ChatSessionsStore;
	ghCapability: GhCapabilityStore;
	localProjectBasePath(): string | null;
	localSettings: LocalSettingsStore;
	modelCatalog: ModelCatalogStore;
	navigation: NavigationStore;
	notifications: NotificationsStore;
	terminalIdentity: { readonly clientId: string | null };
	ws: PairedConnectionPort;
	chatBoardInvalidations: ChatBoardInvalidationHub;
	ticketsInvalidations: TicketsInvalidationHub;
	getRouteIdentity(): string;
	onTerminalLauncherDismissed(): void;
	isTerminalLauncherDismissed(): boolean;
	workspaceLayoutRaw?: string | null;
}

export interface WorkspaceServices {
	restore: ReturnType<typeof parsePersistedWorkspaceLayout>;
	layout: WorkspaceLayoutReader;
	context: ReturnType<typeof createWorkspaceContextStore>;
	projectResolution: ProjectResolutionStore;
	terminals: TerminalRegistry;
	browserTabs: BrowserTabRegistry;
	workspaceInteractionGate: WorkspaceInteractionGate;
	transientLayers: TransientLayerRegistry;
	surfaceFrames: SurfaceFrameRegistry;
	gitQuickSummary: GitQuickSummaryStore;
	gitMutations: GitMutationCoordinator;
	gitBranchActions: GitBranchSelectorState;
	gitReviewDisplay: GitReviewDisplaySettingsStore;
	gitViews: GitViewLauncher;
	singletonSurfaces: SingletonSurfaceRegistry;
	files: FileSessionRegistry;
	workflows: WorkflowWorkspace;
	coordinator: WorkspaceCoordinator;
	windowDnd: WorkspaceWindowDndController;
	hostGeometry: WorkspaceHostGeometryState;
	shortcuts: WorkspaceShortcutDispatcher;
	commands: WorkbenchCommandRegistry;
	destroy(): void;
}

export function createWorkspaceServices(deps: WorkspaceRootDependencies): WorkspaceServices {
	const lifetime = new DisposalStack();
	const workspaceLayoutRaw =
		deps.workspaceLayoutRaw === undefined
			? getLocalStorageItem(LOCAL_STORAGE_KEYS.workspaceLayout)
			: deps.workspaceLayoutRaw;
	const restore = parsePersistedWorkspaceLayout(workspaceLayoutRaw);
	const layout = createWorkspaceLayoutStore(restore.snapshot);
	const persistence = new WorkspaceLayoutPersistence({
		onError: (_error, retry) => {
			deps.notifications.error(m.workspace_layout_persistence_failed(), {
				key: 'workspace-layout-persistence',
				timeoutMs: null,
				action: { label: m.common_retry(), onClick: retry },
			});
		},
	});
	lifetime.defer(() => persistence.destroy());
	const projectBindings = new ProjectBindingRefresh(deps.chatSessions);
	const projectResolution = new ProjectResolutionStore(
		undefined,
		projectBindings.bindingChanged,
		deps.executors,
	);
	lifetime.defer(() => projectResolution.destroy());
	projectBindings.start(projectResolution);
	lifetime.defer(() => projectBindings.destroy());
	const context = createWorkspaceContextStore(
		deps.chatSessions,
		deps.modelCatalog,
		projectResolution,
		deps.executors,
	);
	let placement: WorkspaceCoordinator | null = null;
	let terminalLayoutBinding: TerminalLayoutBinding | null = null;
	const terminals = new TerminalRegistry({
		executors: deps.executors,
		connection: deps.ws,
		getClientId: () => {
			if (!deps.terminalIdentity.clientId) {
				throw new Error('Terminal client identity is not ready');
			}
			return deps.terminalIdentity.clientId;
		},
		onSessionTerminated: (terminalId) => {
			const coordinator = placement;
			if (!coordinator) return;
			void coordinator.handleTerminalSessionTerminated(terminalId).catch(() => {
				deps.notifications.error(m.terminal_session_cleanup_failed());
			});
		},
		onSuccessfulList: (terminalIds, executorId) => {
			terminalLayoutBinding?.handleSuccessfulList(
				terminalIds.filter((id) => terminals.executorIdFor(id) === executorId),
				executorId,
			);
		},
	});
	lifetime.defer(() => terminals.destroy());
	const browserTabs = new BrowserTabRegistry({ connection: deps.ws, executors: deps.executors });
	lifetime.defer(() => browserTabs.destroy());
	const workspaceInteractionGate = new WorkspaceInteractionGate();
	const hostGeometry: WorkspaceHostGeometryState = new WorkspaceHostGeometryState({
		getSnapshot: () => layout.snapshot,
		getIsMobile: () => deps.appShell.isMobile,
		onResizeSettled: async (): Promise<boolean> => {
			try {
				return (await placement?.fitWindowsToHost(() => hostGeometry.size)) ?? true;
			} catch (error) {
				deps.notifications.error(
					error instanceof Error ? error.message : m.workspace_open_failed(),
				);
				return true;
			}
		},
	});
	const resolveSplitAdmission: WorkspaceSplitAdmissionResolver = (snapshot, request) =>
		resolveWorkspaceSplitAdmission({
			snapshot,
			hostSize: hostGeometry.size,
			...request,
		});
	const windowsFitHost: WorkspaceWindowsFitResolver = (root, windowIds) =>
		workspaceWindowsFitHost(root, windowIds, hostGeometry.size);
	const resolvePartitionRatioBounds = createPartitionRatioBoundsResolver(() => hostGeometry.size);
	const windowDnd = new WorkspaceWindowDndController(layout, resolveSplitAdmission);
	lifetime.defer(() => windowDnd.endDrag());
	const unregisterWorkspaceInteraction = workspaceInteractionGate.register({
		cancelApplicationDrag: () => windowDnd.endDrag(),
	});
	lifetime.defer(unregisterWorkspaceInteraction);
	const transientLayers = new TransientLayerRegistry(workspaceInteractionGate);
	const surfaceFrames = new SurfaceFrameRegistry();
	lifetime.defer(() => surfaceFrames.destroy());
	const gitQuickSummary = new GitQuickSummaryStore();
	lifetime.defer(() => gitQuickSummary.destroy());
	const gitMutations = new GitMutationCoordinator({
		onChanged: async (executorId, _effectiveProjectKey, projectPath) => {
			gitProjectInvalidations.markChanged(executorId);
			singletonSurfaces.filesIfPresent()?.refreshForExecutorChange(executorId);
			files.checkExecutorFreshness(executorId);
			await gitQuickSummary.refreshFor({ executorId, projectPath }, 'invalidation');
		},
		onMutationError: (error, executorId, projectPath) => {
			deps.notifications.error(
				`${deps.executors.label(executorId)}: ${projectPath}: ${error instanceof Error ? error.message : String(error)}`,
			);
		},
		onInvalidationError: (error, executorId, _effectiveProjectKey, projectPath) => {
			deps.notifications.error(
				m.git_related_refresh_failed({
					projectPath: `${deps.executors.label(executorId)}: ${projectPath}`,
					detail: error instanceof Error ? error.message : String(error),
				}),
			);
		},
	});
	const createGitBranchSelector = () =>
		new GitBranchSelectorState({
			openMainInert: (commitOpen) => transientLayers.open('main-inert', commitOpen),
			runMutation: (surfaceId, executorId, projectPath, effectiveProjectKey, execute) =>
				gitMutations.run({
					executorId,
					surfaceId,
					effectiveProjectKey,
					projectPath,
					execute,
				}),
		});
	const gitBranchActions = createGitBranchSelector();
	lifetime.defer(() => gitBranchActions.destroy());
	const gitReviewDisplay = new GitReviewDisplaySettingsStore();
	const comparisonPreferences = new LocalGitComparisonPreferences();
	const projectSelection = {
		projectResolution,
		executors: deps.executors,
		projectBasePath: (executorId: string) =>
			deps.executors.get(executorId)?.projectBasePath ??
			(executorId === 'local' ? deps.localProjectBasePath() : null),
	};
	const chatBoardPreferences = new LocalChatBoardPreferences(deps.localSettings);
	const singletonSurfaces = new SingletonSurfaceRegistry({
		projectSelection,
		executors: deps.executors,
		createTickets: () => new TicketsController({ invalidations: deps.ticketsInvalidations }),
		createChatBoard: () =>
			new ChatBoardController({
				api: chatBoardApi,
				invalidations: deps.chatBoardInvalidations,
				preferences: chatBoardPreferences,
			}),
		createCommit: () =>
			new CommitController({
				projectSelection,
				createGitBranchSelector,
				gitMutations,
				invalidationVersion: (executorId) => gitProjectInvalidations.version(executorId),
				reviewDisplay: gitReviewDisplay,
				runMutation: (request) =>
					gitMutations.run({
						surfaceId: singletonSurfaceId('commit'),
						...request,
					}),
			}),
		createPullRequests: () => createPullRequestsStore({projectSelection}),
		createGitBranchSelector,
		gitMutations,
		invalidationVersion: (executorId) => gitProjectInvalidations.version(executorId),
		reviewDisplay: gitReviewDisplay,
		comparisonPreferences,
	});
	lifetime.defer(() => singletonSurfaces.destroy());
	const domainBindings = new WorkspaceDomainBindings({
		workspaceContext: context,
		projectResolution,
		localSettings: deps.localSettings,
		singletons: singletonSurfaces,
		gitQuickSummary,
		gitBranchActions,
	});
	lifetime.defer(() => domainBindings.destroy());

	const directoryLinkOpener = new DirectoryLinkOpener({
		layout,
		executors: deps.executors,
		appShell: deps.appShell,
		notifications: deps.notifications,
		openFiles: () => coordinator.openSingleton('files'),
		revealDirectory: (identity) => singletonSurfaces.files().openDirectory(identity),
	});
	lifetime.defer(() => directoryLinkOpener.destroy());
	const fileDocumentVisibility = new FileDocumentVisibility();
	const getEditorSettings = () => sourceEditorSettings(deps.localSettings);
	const files: FileSessionRegistry = new FileSessionRegistry({
		saveText: async (request, options) => {
			try {
				return await saveText(request, options);
			} finally {
				const executorId = effectiveExecutorId(request.executorId);
				gitProjectInvalidations.markChanged(executorId);
				for (const project of gitQuickSummary.visibleProjects) {
					if (project.executorId === executorId)
						gitQuickSummary.scheduleRefreshFor(project, 'invalidation', 100);
				}
			}
		},
		isExecutorAvailable: (executorId) => deps.executors.filesAvailable(executorId),
		getIsMobile: () => deps.appShell.isMobile,
		getDefaultPlacement: (mode, origin) =>
			resolveConfiguredFilePlacement(
				deps.localSettings,
				mode,
				origin,
				placement?.defaultWindowId ?? 'window-main',
			),
		getEditorSettings,
		getPlacement: () => {
			if (!placement) throw new Error('Workspace placement is not ready');
			return placement;
		},
		deploymentId: FILE_RECOVERY_DEPLOYMENT_ID,
		onRecoveryError: (document, error) => {
			deps.notifications.error(
				m.file_recovery_checkpoint_failed({ fileName: document.fileName, detail: error.message }),
				{
					key: `file-recovery:${document.id}`,
					timeoutMs: null,
					action: {
						label: m.file_recovery_retry(),
						onClick: () => {
							void files.flushRecovery();
						},
					},
				},
			);
		},
		captureDirectoryOpen: directoryLinkOpener.captureDirectoryOpen,
		onOpenError: (request, error) => {
			console.error('Failed to open path', error);
			deps.notifications.error(
				m.file_session_open_failed({
					fileName: request.relativePath.split('/').pop() ?? request.relativePath,
					detail: error instanceof Error ? error.message : String(error),
				}),
			);
		},
		openMainInert: (commitOpen) => transientLayers.open('main-inert', commitOpen),
		isDocumentVisible: fileDocumentVisibility.isVisible,
	});
	lifetime.defer(() => void files.destroyAll());
	const workflows = createWorkflowWorkspace(getEditorSettings, files);
	lifetime.defer(() => workflows.destroy());
	workflows.restoreSurfaces(
		Object.values(restore.snapshot.surfaces).filter((surface) => isWorkflowSurface(surface)),
	);
	const coordinator = new WorkspaceCoordinator({
		arbiter: new WorkspaceTransitionArbiter(layout, layout),
		terminals,
		browserTabs,
		workspaceContext: context,
		projectResolution,
		appShell: deps.appShell,
		workspaceInteractionGate,
		transientLayers,
		files,
		workflows,
		singletons: singletonSurfaces,
		gitMutations,
		surfaceFrames,
		resolveSplitAdmission,
		windowsFitHost,
		getHostSize: () => hostGeometry.measureHostSize(),
		resolvePartitionRatioBounds,
		onLayoutChanged: (snapshot) => {
			hostGeometry.layoutPublished();
			persistence.schedule(snapshot);
			fileDocumentVisibility.synchronize(files, snapshot, coordinator.isMobile);
		},
		onTerminalLauncherDismissed: deps.onTerminalLauncherDismissed,
		getRouteIdentity: deps.getRouteIdentity,
	});
	const deletedRunSurfaces = new DeletedRunSurfaceCloser({
		chatSessions: deps.chatSessions,
		layout,
		workflows,
		notifications: deps.notifications,
		closeSurface: (surfaceId) => coordinator.closeSurface(surfaceId),
	});
	lifetime.defer(() => deletedRunSurfaces.destroy());
	const gitViews = new GitViewLauncher(coordinator, singletonSurfaces);
	placement = coordinator;
	terminalLayoutBinding = new TerminalLayoutBinding({
		restoreSource: restore.source,
		workspace: coordinator,
		isLauncherDismissed: () => deps.isTerminalLauncherDismissed(),
		onError: (error) => {
			console.error('Failed to reconcile the terminal workspace layout', error);
			deps.notifications.error(m.terminal_restore_failed(), {
				key: 'terminal-layout-restore',
			});
		},
	});
	lifetime.defer(() => terminalLayoutBinding?.destroy());
	const commands = new WorkbenchCommandRegistry({
		workspace: coordinator,
		workflows,
		files,
		terminals,
		appShell: deps.appShell,
		filesSurface: () => singletonSurfaces.files(),
		filesSurfaceIfPresent: () => singletonSurfaces.filesIfPresent(),
		onError: (error) =>
			deps.notifications.error(error instanceof Error ? error.message : m.workspace_open_failed()),
		onInfo: (message) => deps.notifications.info(message, { key: 'file-command-feedback' }),
	});
	const shortcuts = new WorkspaceShortcutDispatcher({
		workspace: coordinator,
		transients: transientLayers,
		appShell: deps.appShell,
		navigation: deps.navigation,
		commands,
		localSettings: deps.localSettings,
		clipboard: {
			readClipboardText: () => navigator.clipboard.readText(),
			requestNativePaste: () => requestNativePaste(),
			onClipboardError: (message) =>
				deps.notifications.error(message, { key: 'clipboard-shortcut' }),
		},
		onError: (error) =>
			deps.notifications.error(error instanceof Error ? error.message : m.workspace_open_failed()),
	});
	const stopGitExecutorBinding = deps.executors.onChanged(() => {
		const ids = new Set(deps.executors.executors.map((executor) => executor.id));
		gitProjectInvalidations.pruneExecutors(ids);
		gitQuickSummary.pruneExecutors(ids);
		singletonSurfaces.pruneGitExecutors(ids);
	});
	lifetime.defer(stopGitExecutorBinding);

	return {
		restore,
		layout,
		context,
		projectResolution,
		terminals,
		browserTabs,
		workspaceInteractionGate,
		transientLayers,
		surfaceFrames,
		gitQuickSummary,
		gitMutations,
		gitBranchActions,
		gitReviewDisplay,
		gitViews,
		singletonSurfaces,
		files,
		workflows,
		coordinator,
		windowDnd,
		hostGeometry,
		shortcuts,
		commands,
		destroy: () => lifetime.dispose(),
	};
}
