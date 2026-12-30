import type { ConversationEvents } from '$lib/chat/sync/conversation-events.js';
import { createContext } from 'svelte';
import type { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import type { AuthStore } from '$lib/stores/auth.svelte';
import type { TicketSourceNavigationController } from '$lib/tickets/navigation/ticket-source-navigation-controller.js';
import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import type { NavigationStore } from '$lib/stores/navigation';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';
import type { WsConnection } from '$lib/ws/connection.svelte';
import type { ChatProcessingPresentationRegistry } from '$lib/chat/sync/chat-processing-reconciler.svelte.js';
import type { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import type { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
import type { NewChatPromptDraftStore } from '$lib/chat/new-chat/new-chat-prompt-draft.js';
import type { AgentState } from '$lib/chat/conversation/agent-state.svelte.js';
import type { ConversationLifecyclePort } from '$lib/chat/conversation/conversation-lifecycle-registry.svelte.js';
import type { ConversationPanelRegistry } from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
import type { ConversationUiPort } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import type { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import type { ReadReceiptOutboxStore } from '$lib/chat/sessions/read-receipt-outbox.svelte.js';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import type { NotificationsStore } from '$lib/stores/notifications.svelte';
import type { SidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
import type { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte.js';
import type { SidebarProjectCollapseStore } from '$lib/sidebar/projects/sidebar-project-collapse.svelte.js';
import type { AppTitleStore } from '$lib/stores/app-title';
import type { MinuteClockStore } from '$lib/stores/minute-clock.svelte';
import type { GhCapabilityContext } from '$lib/git/pull-requests/gh-capability.svelte';
import type { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte';
import type { PreamblesStore } from '$lib/preambles/preambles-store.svelte';
import type { ChatPreambleSelectionInvalidationHub } from '$lib/preambles/chat-selection-invalidation-hub.js';
import type { SnippetsStore } from '$lib/snippets/snippets-store.svelte';
import type { WorkspaceLayoutReader } from '$lib/workspace/surface-types';
import type { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte';
import type { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte';
import type { TerminalRegistry } from '$lib/terminal/sessions/terminal-registry.svelte.js';
import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
import type { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
import type { SurfaceFrameRegistry } from '$lib/workspace/surface-frame-registry';
import type { WorkspaceShortcutDispatcher } from '$lib/workspace/workspace-shortcuts';
import type { ConversationCommandsRegistry } from '$lib/app/conversation-commands.svelte.js';
import type { ForegroundRecoveryCoordinator } from '$lib/app/foreground-recovery-coordinator.js';
import type { WorkbenchCommandRegistry } from '$lib/app/workbench-commands.svelte.js';
import type { GitQuickSummaryStore } from '$lib/git/surface/git-quick-summary.svelte.js';
import type { GitBranchSelectorState } from '$lib/git/targets/git-branch-selector-state.svelte.js';
import type { SingletonSurfaceRegistry } from '$lib/app/singleton-surfaces.svelte.js';
import type { GitReviewDisplaySettingsStore } from '$lib/git/review/git-review-display-settings.svelte.js';
import type { GitViewLauncher } from '$lib/git/surface/git-view-launcher.js';
import type { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import type { WorkspaceHostGeometryState } from '$lib/workspace/workspace-host-geometry.svelte.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { ThemeProfile } from '$lib/theme/themes.js';

export interface ThemeRuntime {
	readonly profile: ThemeProfile;
}

export const [getAuth, setAuth] = createContext<AuthStore>();
export const [getTicketSourceNavigation, setTicketSourceNavigation] =
	createContext<TicketSourceNavigationController>();
export const [getNavigation, setNavigation] = createContext<NavigationStore>();
export const [getChatSessions, setChatSessions] = createContext<ChatSessionsStore>();
export const [getAppShell, setAppShell, hasAppShell] = createContext<AppShellStore>();
export const [getConversationEvents, setConversationEvents] = createContext<ConversationEvents>();
export const [getWs, setWs] = createContext<WsConnection>();
export const [getChatProcessingReconciler, setChatProcessingReconciler] =
	createContext<ChatProcessingPresentationRegistry>();
export const [getFileSessions, setFileSessions] = createContext<FileSessionRegistry>();
export const [getWorkflowWorkspace, setWorkflowWorkspace] = createContext<WorkflowWorkspace>();
export const [getReadReceiptOutbox, setReadReceiptOutbox] = createContext<ReadReceiptOutboxStore>();
export const [getModelCatalog, setModelCatalog] = createContext<ModelCatalogStore>();
export const [getExecutors, setExecutors, hasExecutors] = createContext<ExecutorsStore>();
export const [getApiProviders, setApiProviders] = createContext<ApiProvidersStore>();
export const [getNotifications, setNotifications] = createContext<NotificationsStore>();
export const [getSidebarSearch, setSidebarSearch] = createContext<SidebarSearchStore>();
export const [getSidebarOrder, setSidebarOrder] =
	createContext<Pick<SidebarOrderController, 'moveChatToBoundary'>>();
export const [getGhCapability, setGhCapability] = createContext<GhCapabilityContext>();
export const [getForegroundRecovery, setForegroundRecovery, hasForegroundRecovery] =
	createContext<Pick<ForegroundRecoveryCoordinator, 'registerTranscriptRecovery'>>();
export const [getSidebarProjectCollapse, setSidebarProjectCollapse] =
	createContext<SidebarProjectCollapseStore>();
export const [getAppTitle, setAppTitle] = createContext<AppTitleStore>();
export const [getMinuteClock, setMinuteClock] = createContext<MinuteClockStore>();
export const [getScheduledPrompts, setScheduledPrompts] = createContext<ScheduledPromptsStore>();
export const [getPreambles, setPreambles, hasPreambles] = createContext<PreamblesStore>();
export const [getChatPreambleSelectionInvalidationHub, setChatPreambleSelectionInvalidationHub] =
	createContext<ChatPreambleSelectionInvalidationHub>();
export const [getSnippets, setSnippets] = createContext<SnippetsStore>();
export const [getWorkspaceLayout, setWorkspaceLayout] = createContext<WorkspaceLayoutReader>();
export const [getWorkspaceContext, setWorkspaceContext] = createContext<WorkspaceContextStore>();
export const [getProjectResolution, setProjectResolution] = createContext<ProjectResolutionStore>();
export const [getTerminalRegistry, setTerminalRegistry] = createContext<TerminalRegistry>();
export const [getBrowserTabs, setBrowserTabs] = createContext<BrowserTabRegistry>();
export const [getWorkspaceCoordinator, setWorkspaceCoordinator] =
	createContext<WorkspaceCoordinator>();
export const [getWorkspaceWindowDnd, setWorkspaceWindowDnd] =
	createContext<WorkspaceWindowDndController>();
export const [getWorkspaceHostGeometry, setWorkspaceHostGeometry] =
	createContext<WorkspaceHostGeometryState>();
const [getRequiredTransientLayers, setTransientLayersContext] =
	createContext<TransientLayerRegistry>();
export const getTransientLayers = getRequiredTransientLayers;
export const setTransientLayers = setTransientLayersContext;
export function getOptionalTransientLayers(): TransientLayerRegistry | null {
	try {
		return getRequiredTransientLayers();
	} catch {
		return null;
	}
}
export const [getSurfaceFrames, setSurfaceFrames] = createContext<SurfaceFrameRegistry>();
const [getRequiredWorkspaceShortcuts, setWorkspaceShortcutsContext] =
	createContext<WorkspaceShortcutDispatcher>();
export const getWorkspaceShortcuts = getRequiredWorkspaceShortcuts;
export const setWorkspaceShortcuts = setWorkspaceShortcutsContext;
export function getOptionalWorkspaceShortcuts(): WorkspaceShortcutDispatcher | null {
	try {
		return getRequiredWorkspaceShortcuts();
	} catch {
		return null;
	}
}
export const [getWorkbenchCommands, setWorkbenchCommands] =
	createContext<WorkbenchCommandRegistry>();
export const [getConversationCommands, setConversationCommands] =
	createContext<ConversationCommandsRegistry>();
export const [getGitQuickSummary, setGitQuickSummary] = createContext<GitQuickSummaryStore>();
export const [getGitBranchActions, setGitBranchActions] = createContext<GitBranchSelectorState>();
export const [getGitReviewDisplay, setGitReviewDisplay] =
	createContext<GitReviewDisplaySettingsStore>();
export const [getGitViewLauncher, setGitViewLauncher] = createContext<GitViewLauncher>();
export const [getSingletonSurfaces, setSingletonSurfaces] =
	createContext<SingletonSurfaceRegistry>();

export interface WorkspaceChatActions {
	requestDelete: (chat: ChatSessionRecord) => void;
	requestRename: (chat: ChatSessionRecord) => void;
	requestDetails: (chat: ChatSessionRecord) => void;
	requestShare: (chat: ChatSessionRecord) => void;
	requestProjectPath: (chat: ChatSessionRecord) => void;
	requestParent: (chat: ChatSessionRecord) => void;
	toggleArchive: (chat: ChatSessionRecord) => void;
	configurePreambles: (chat: ChatSessionRecord, transcriptViewId: string) => void;
	fork: (chat: ChatSessionRecord) => void;
	reload: (chat: ChatSessionRecord) => void;
}

export const [getLocalSettings, setLocalSettings] = createContext<LocalSettingsStore>();
export const [getThemeRuntime, setThemeRuntime] = createContext<ThemeRuntime>();
export const [getRemoteSettings, setRemoteSettings] = createContext<RemoteSettingsStore>();

export const [getComposerState, setComposerState] = createContext<ComposerState>();
export const [getChatDrafts, setChatDrafts] = createContext<ChatDraftStore>();
export const [getNewChatPromptDrafts, setNewChatPromptDrafts] =
	createContext<NewChatPromptDraftStore>();
export const [getAgentState, setAgentState] = createContext<AgentState>();
export const [getConversationUi, setConversationUi] = createContext<ConversationUiPort>();
export const [getConversationLifecycles, setConversationLifecycles] =
	createContext<ConversationLifecyclePort>();
export const [getConversationPanels, setConversationPanels] =
	createContext<ConversationPanelRegistry>();
