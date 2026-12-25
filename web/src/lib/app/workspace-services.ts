import * as m from '$lib/paraglide/messages.js';
import type { CanonicalFileIdentity } from '$shared/file-contracts';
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
import type {
	FileOpenPlacementPreference,
	LocalSettingsStore,
} from '$lib/stores/local-settings.svelte.js';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import type { NavigationStore } from '$lib/stores/navigation.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import { createPullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
import { CommitController } from '$lib/git/commit/commit-controller.svelte.js';
import { SingletonSurfaceRegistry } from '$lib/app/singleton-surfaces.svelte.js';
import { ChatBoardController } from '$lib/chat-board/catalog/chat-board-controller.svelte.js';
import { TicketsController } from '$lib/tickets/catalog/tickets-controller.svelte.js';
import type { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub.js';
import type { ChatBoardInvalidationHub } from '$lib/chat-board/catalog/chat-board-invalidation-hub.js';
import { chatBoardApi } from '$lib/api/chat-boards.js';
import { saveText } from '$lib/api/files.js';
import { effectiveExecutorId } from '$shared/executors';
import type { WorkflowRunStatus } from '$shared/workflow-types';
import { TerminalRegistry } from '$lib/terminal/sessions/terminal-registry.svelte.js';
import { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import type { PairedConnectionPort } from '$lib/ws/connection.svelte.js';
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
import { WorkbenchCommandRegistry } from './workbench-commands.svelte.js';
import { FILE_RECOVERY_DEPLOYMENT_ID } from '$lib/files/persistence/file-recovery-identity.js';
import { WorkspaceTransitionArbiter } from '$lib/workspace/workspace-transition-arbiter.js';
import { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import { WorkspaceHostGeometryState } from '$lib/workspace/workspace-host-geometry.svelte.js';
import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
import {
	floorWorkspacePixels,
	resolveWorkspacePartitionRatioBounds,
	resolveWorkspaceSplitAdmission,
	workspaceWindowsFitHost,
	type WorkspaceWindowsFitResolver,
	type WorkspacePartitionRatioBoundsResolver,
	type WorkspaceSplitAdmissionResolver,
} from '$lib/workspace/window-geometry-policy.js';
import { computeWindowRects } from '$lib/workspace/window-tree.js';
import { createWorkflowWorkspace } from '$lib/workflows/workflow-workspace-factory.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { visiblePresentationMap } from '$lib/workspace/visible-presentations.js';
import {
	isWorkflowSurface,
	singletonSurfaceId,
	workflowRunSurface,
	type DesktopPlacement,
	type WorkspaceWindowId,
	type PresentationHostId,
	type WorkspaceLayoutReader,
	type WorkspaceLayoutSnapshot,
} from '$lib/workspace/surface-types.js';

function presentedFileDocuments(
	snapshot: WorkspaceLayoutSnapshot,
	isMobile: boolean,
	files: FileSessionRegistry,
): Set<string> {
	const documents = new Set<string>();
	for (const id of visiblePresentationMap(snapshot, isMobile ? 'mobile' : 'desktop').values()) {
		const surface = snapshot.surfaces[id];
		if (surface?.type !== 'file') continue;
		const view = files.get(surface.fileSessionId);
		if (view) documents.add(view.documentId);
	}
	return documents;
}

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
	const bindingRefreshes = new Map<string, Promise<void>>();
	const projectResolution = new ProjectResolutionStore(
		undefined,
		(target) => {
			if (deps.chatSessions.byId[target.chatId]?.projectPath !== target.projectPath) return;
			if (bindingRefreshes.has(target.chatId)) return;
			const refresh = (async () => {
				try {
					await deps.chatSessions.quietRefreshChats();
				} catch {
				}
			})();
			bindingRefreshes.set(target.chatId, refresh);
			void refresh.then(() => {
				if (bindingRefreshes.get(target.chatId) === refresh) {
					bindingRefreshes.delete(target.chatId);
				}
			});
		},
		deps.executors,
	);
	const stopProjectPathBinding = deps.chatSessions.onProjectPathChanged(
		(chatId, projectPath, executorId) => {
			if (projectPath === null) projectResolution.removeChatTargets(chatId);
			else projectResolution.markObsoleteChatTargets(chatId, projectPath, executorId);
		},
	);
	for (const chat of deps.chatSessions.orderedChats) {
		if (chat.status !== 'draft') {
			projectResolution.markObsoleteChatTargets(chat.id, chat.projectPath, chat.executorId);
		}
	}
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
	const browserTabs = new BrowserTabRegistry({ connection: deps.ws, executors: deps.executors });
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
	const partitionsByRoot = new WeakMap<
		WorkspaceLayoutSnapshot['desktopRoot'],
		Map<string, ReturnType<typeof computeWindowRects>['partitions'][number]>
	>();
	const resolvePartitionRatioBounds: WorkspacePartitionRatioBoundsResolver = (
		snapshot,
		partitionId,
	) => {
		const root = snapshot.desktopRoot;
		let partitions = partitionsByRoot.get(root);
		if (!partitions) {
			partitions = new Map(
				computeWindowRects(root).partitions.map((entry) => [entry.partition.id, entry]),
			);
			partitionsByRoot.set(root, partitions);
		}
		const entry = partitions.get(partitionId);
		if (!entry) return null;
		const size = hostGeometry.size;
		let partitionAxisPixels: number | null = null;
		if (size) {
			const horizontal = entry.partition.direction === 'horizontal';
			const boundsFraction = horizontal ? entry.bounds.width : entry.bounds.height;
			const hostPixels = horizontal ? size.width : size.height;
			partitionAxisPixels = floorWorkspacePixels(boundsFraction, hostPixels);
		}
		return {
			currentRatio: entry.partition.ratio,
			bounds: resolveWorkspacePartitionRatioBounds({
				partition: entry.partition,
				partitionAxisPixels,
			}),
		};
	};
	const windowDnd = new WorkspaceWindowDndController(layout, resolveSplitAdmission);
	const unregisterWorkspaceInteraction = workspaceInteractionGate.register({
		cancelApplicationDrag: () => windowDnd.endDrag(),
	});
	const transientLayers = new TransientLayerRegistry(workspaceInteractionGate);
	const surfaceFrames = new SurfaceFrameRegistry();
	const gitQuickSummary = new GitQuickSummaryStore();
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
	const gitReviewDisplay = new GitReviewDisplaySettingsStore();
	const comparisonPreferences = new LocalGitComparisonPreferences();
	const projectSelection = {
		projectResolution,
		executors: deps.executors,
		projectBasePath: (executorId: string) =>
			deps.executors.get(executorId)?.projectBasePath ??
			(executorId === 'local' ? deps.localProjectBasePath() : null),
	};
	const singletonSurfaces = new SingletonSurfaceRegistry({
		projectSelection,
		executors: deps.executors,
		createTickets: () => new TicketsController({ invalidations: deps.ticketsInvalidations }),
		createChatBoard: () =>
			new ChatBoardController({
				api: chatBoardApi,
				invalidations: deps.chatBoardInvalidations,
				preferences: {
					get selectedBoardId() {
						return deps.localSettings.selectedChatBoardId;
					},
					setSelectedBoardId(boardId) {
						deps.localSettings.set('selectedChatBoardId', boardId);
					},
					get itemLayout() {
						return deps.localSettings.chatBoardItemLayout;
					},
					setItemLayout(layout) {
						deps.localSettings.set('chatBoardItemLayout', layout);
					},
					getActiveColumnId(boardId) {
						return deps.localSettings.chatBoardActiveColumnByBoardId[boardId] ?? null;
					},
					setActiveColumnId(boardId, columnId) {
						deps.localSettings.set('chatBoardActiveColumnByBoardId', {
							...deps.localSettings.chatBoardActiveColumnByBoardId,
							[boardId]: columnId,
						});
					},
					pruneActiveColumns(boards) {
						deps.localSettings.pruneChatBoardActiveColumns(boards);
					},
				},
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
	const domainBindings = new WorkspaceDomainBindings({
		workspaceContext: context,
		projectResolution,
		localSettings: deps.localSettings,
		singletons: singletonSurfaces,
		gitQuickSummary,
		gitBranchActions,
	});

	let linkGeneration = 0;
	function captureDirectoryOpen(executorId: string) {
		const generation = ++linkGeneration;
		const dialogId = layout.snapshot.dialogFileSurfaceId;
		const pathContext = deps.executors.pathContextKey(executorId);

		function assertExecutorCurrent(): void {
			if (
				!deps.executors.filesAvailable(executorId) ||
				deps.executors.pathContextKey(executorId) !== pathContext
			) {
				throw new Error(m.file_command_executor_unavailable());
			}
		}

		return async (identity: CanonicalFileIdentity) => {
			if (generation !== linkGeneration) return;
			assertExecutorCurrent();
			await coordinator.openSingleton('files');
			if (generation !== linkGeneration) return;
			assertExecutorCurrent();
			singletonSurfaces.files().openDirectory(identity);

			if (dialogId && !deps.appShell.isMobile && layout.snapshot.dialogFileSurfaceId === dialogId) {
				deps.notifications.info(
					m.file_session_opened_in_another_view({ fileName: m.workspace_surface_files() }),
					{ key: 'file-opened-behind-dialog' },
				);
			}
		};
	}

	let visibleFileDocuments = new Set<string>();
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
		getEditorSettings: () => ({
			get vimMode() {
				return deps.localSettings.codeEditorVimMode;
			},
			get wordWrap() {
				return deps.localSettings.codeEditorWordWrap;
			},
			get showLineNumbers() {
				return deps.localSettings.codeEditorLineNumbers;
			},
			get fontSize() {
				return Number.parseInt(deps.localSettings.codeEditorFontSize, 10) || 12;
			},
		}),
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
		captureDirectoryOpen,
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
		isDocumentVisible: (documentId) => visibleFileDocuments.has(documentId),
	});
	const workflows = createWorkflowWorkspace(deps.localSettings, files);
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
			if (!files.hasOpenDocuments()) {
				visibleFileDocuments.clear();
				return;
			}
			const previous = visibleFileDocuments;
			visibleFileDocuments = presentedFileDocuments(snapshot, coordinator.isMobile, files);
			for (const id of previous) {
				if (!visibleFileDocuments.has(id)) files.documentVisibilityChanged(id);
			}
			for (const id of visibleFileDocuments) {
				if (!previous.has(id)) files.documentVisibilityChanged(id);
			}
		},
		onTerminalLauncherDismissed: deps.onTerminalLauncherDismissed,
		getRouteIdentity: deps.getRouteIdentity,
	});
	let runsAtFetchStart: {
		generation: number;
		open: readonly string[];
		retainedDecisions: ReadonlySet<string>;
	} | null = null;
	const openRunIds = () =>
		Object.values(layout.snapshot.surfaces).flatMap((surface) =>
			surface.type === 'workflow-run' ? [surface.runId] : [],
		);
	const closeRun = (runId: string) => {
		void coordinator.closeSurface(workflowRunSurface(runId).id).catch((error) => {
			deps.notifications.error(error instanceof Error ? error.message : String(error));
		});
	};
	const stopRunSurfaceFetchStart = deps.chatSessions.onChatListFetchStart((generation) => {
		runsAtFetchStart = {
			generation,
			open: openRunIds(),
			retainedDecisions: workflows.retainedDecisionRunIds(),
		};
	});
	const stopRunSurfaceRefresh = deps.chatSessions.onChatListRefresh((generation) => {
		if (runsAtFetchStart?.generation !== generation) return;
		const { open: openAtStart, retainedDecisions } = runsAtFetchStart;
		runsAtFetchStart = null;
		if (openAtStart.length === 0 && retainedDecisions.size === 0) return;
		const statuses = new Map<string, WorkflowRunStatus>();
		for (const run of deps.chatSessions.workflowRuns) {
			statuses.set(run.runId, run.status);
		}
		workflows.pruneRetainedDecisions(retainedDecisions, statuses);
		for (const runId of openAtStart) {
			if (!statuses.has(runId)) closeRun(runId);
		}
	});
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
		onError: (error) =>
			deps.notifications.error(error instanceof Error ? error.message : m.workspace_open_failed()),
	});
	const stopGitExecutorBinding = deps.executors.onChanged(() => {
		const ids = new Set(deps.executors.executors.map((executor) => executor.id));
		gitProjectInvalidations.pruneExecutors(ids);
		gitQuickSummary.pruneExecutors(ids);
		singletonSurfaces.pruneGitExecutors(ids);
	});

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
		destroy() {
			linkGeneration++;
			stopRunSurfaceFetchStart();
			stopRunSurfaceRefresh();
			stopGitExecutorBinding();
			windowDnd.endDrag();
			unregisterWorkspaceInteraction();
			domainBindings.destroy();
			terminalLayoutBinding?.destroy();
			terminals.destroy();
			browserTabs.destroy();
			void files.destroyAll();
			workflows.destroy();
			surfaceFrames.destroy();
			singletonSurfaces.destroy();
			gitQuickSummary.destroy();
			gitBranchActions.destroy();
			stopProjectPathBinding();
			projectResolution.destroy();
			persistence.destroy();
		},
	};
}
