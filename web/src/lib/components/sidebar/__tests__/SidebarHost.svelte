<script lang="ts">
	import { sidebarOrderErrorMessage } from '../sidebar-order-notifications';
	import { normalizeSidebarGroupingFields } from '$lib/sidebar/display/sidebar-preferences';

	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { localExecutor } from '$lib/executors/__tests__/fixtures';
	import type { ExecutorSnapshot } from '$shared/executors';
	import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
	import { onDestroy, untrack } from 'svelte';
	import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
	import Sidebar from '../Sidebar.svelte';
	import { DEFAULT_IDLE_DELEGATE_VISIBILITY } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
	import SidebarDisplayDialog from '../SidebarDisplayDialog.svelte';
	import { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte';
	import {
		defaultSidebarDisplayPreferences,
		type SidebarDisplayPreferences,
	} from '$lib/sidebar/display/sidebar-display-options';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import type { SidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
	import * as api from '$lib/api/chats';
	import { TYPOGRAPHY_DEFAULTS } from '$lib/theme/typography.js';
	import SidebarSearchDialogs from '../search/SidebarSearchDialogs.svelte';
	import {
		setAppShell,
		setLocalSettings,
		setMinuteClock,
		setModelCatalog,
		setNotifications,
		setReadReceiptOutbox,
		setRemoteSettings,
		setSidebarProjectCollapse,
		setChatSessions,
		setSidebarSearch,
	} from '$lib/context';
	import {
		createSidebarSearchStore,
		type SidebarSearchStore,
	} from '$lib/sidebar/search/sidebar-search-store.svelte.js';
	import type { ChatListLoadStatus } from '$lib/chat/sessions/chat-sessions-contract';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
	import { SidebarProjectCollapseStore } from '$lib/sidebar/projects/sidebar-project-collapse.svelte';
	import type { SidebarSortMode } from '$lib/sidebar/display/preference-definitions.js';
	import type { ChatSearchSort } from '$shared/chat-search';
	import { setWorkspaceWindowDndTestContext } from './workspace-window-dnd-test-context.js';
	import { workspaceSplitAdmissions } from '$lib/workspace/__tests__/workspace-geometry-test-fixtures.js';

	interface SidebarHostProps extends Partial<SidebarDisplayPreferences> {
		executors?: readonly ExecutorSnapshot[];
		chats?: ChatSessionRecord[];
		isLoading?: boolean;
		chatListStatus?: ChatListLoadStatus;
		chatListError?: string | null;
		onRetry?: () => Promise<void> | void;
		chatSessions?: ChatSessionsStore;
		projectCollapse?: SidebarProjectCollapseStore;
		isMobile?: boolean;
		notifications?: unknown;
		selectedChatId?: string | null;
		sidebarSearch?: SidebarSearchStore;
		autoLoadSavedSearches?: boolean;
		reduceMotion?: boolean;
		sidebarSortMode?: SidebarSortMode;
		sidebarSearchResultSort?: ChatSearchSort;
		onQuietRefresh?: () => Promise<void> | void;
		onRequestRecenter?: () => void;
		onChatSelect?: (chatId: string) => void;
		onTileWorkingChats?: (chatIds: readonly string[]) => Promise<number>;
		onNewChat?: () => void;
		onNewProjectChat?: (project: NewChatProjectTarget) => void;
		onShowWorkflows?: () => void;
		onShowUsage?: () => void;
		workflowControls?: SidebarWorkflowControls;
		projection?: SidebarChatListProjection;
		onMarkChatsRead?: (chatIds: readonly string[]) => Promise<void> | void;
	}

	let {
		executors,
		chats = [],
		isLoading = false,
		chatListStatus = 'ready',
		chatListError = null,
		onRetry,
		chatSessions,
		projectCollapse,
		isMobile = false,
		notifications,
		selectedChatId = null,
		sidebarSearch,
		autoLoadSavedSearches = true,
		sidebarGroupingFields = [{ field: 'project', enabled: true }],
		sidebarNestDelegatedChats = false,
		sidebarSeparateArchivedBranches = false,
		sidebarHideIdleDelegatedChats = false,
		sidebarIdleDelegateVisibility = DEFAULT_IDLE_DELEGATE_VISIBILITY,
		sidebarInactivityDuration = '3-days',
		sidebarGroupNestedProjectPaths = false,
		sidebarChatItemLayout = 'detailed',
		sidebarShowProjectPath = false,
		reduceMotion = false,
		collapseDelegatedChatsByDefault = false,
		sidebarSortMode = 'manual',
		sidebarSearchResultSort = 'relevance',
		onQuietRefresh = () => Promise.resolve(),
		onRequestRecenter = () => {},
		onChatSelect = () => {},
		onTileWorkingChats,
		onNewChat = () => {},
		onNewProjectChat = () => {},
		onShowWorkflows = () => {},
		onShowUsage = () => {},
		workflowControls,
		projection: projectionOverride,
		onMarkChatsRead = () => Promise.resolve(),
	}: SidebarHostProps = $props();
	let displayOpen = $state(false);
	let displayReturnFocus = $state<(() => void) | undefined>();
	let displayedChats = $derived(chatSessions?.orderedChats ?? chats);
	untrack(() => setExecutorsTestContext(executors ?? [localExecutor]));

	setAppShell({
		get isMobile() {
			return isMobile;
		},
		onSidebarRecenterRequested() {
			return () => {};
		},
		onRenameSelectedChatRequested() {
			return () => {};
		},
		onRenameRunRequested() {
			return () => {};
		},
		onDeleteSelectedChatRequested() {
			return () => {};
		},
		onSidebarSearchRequested() {
			return () => {};
		},
		projectBasePath: '/workspace',
		requestSidebarRecenterToSelected() {
			onRequestRecenter();
		},
		requestComposerFocus() {},
	} as never);

	setReadReceiptOutbox({
		markChatsReadNow(chatIds: readonly string[]) {
			return Promise.resolve(onMarkChatsRead(chatIds));
		},
	} as never);

	function getNotificationsContext(): unknown {
		return (
			notifications ?? {
				error() {},
				info() {},
			}
		);
	}

	setNotifications(getNotificationsContext() as never);
	setRemoteSettings({
		snapshot: {
			features: {
				transcriptSearch: { enabled: true },
				agentCommands: { enabled: true, chatIdDiscovery: true, sendMessage: true },
			},
		},
	} as never);
	setLocalSettings({
		...TYPOGRAPHY_DEFAULTS,
		...defaultSidebarDisplayPreferences(),
		sidebarWidth: 320,
		get sidebarNestDelegatedChats() {
			return sidebarNestDelegatedChats;
		},
		get collapseDelegatedChatsByDefault() {
			return collapseDelegatedChatsByDefault;
		},
		get sidebarSeparateArchivedBranches() {
			return sidebarSeparateArchivedBranches;
		},
		get sidebarHideIdleDelegatedChats() {
			return sidebarHideIdleDelegatedChats;
		},
		get sidebarIdleDelegateVisibility() {
			return sidebarIdleDelegateVisibility;
		},
		setSidebarDisplay(value: SidebarDisplayPreferences) {
			collapseDelegatedChatsByDefault = value.collapseDelegatedChatsByDefault;
			sidebarGroupingFields = value.sidebarGroupingFields;
			sidebarNestDelegatedChats = value.sidebarNestDelegatedChats;
			sidebarSeparateArchivedBranches = value.sidebarSeparateArchivedBranches;
			sidebarHideIdleDelegatedChats = value.sidebarHideIdleDelegatedChats;
			sidebarIdleDelegateVisibility = value.sidebarIdleDelegateVisibility;
			sidebarInactivityDuration = value.sidebarInactivityDuration;
			sidebarGroupNestedProjectPaths = value.sidebarGroupNestedProjectPaths;
			sidebarChatItemLayout = value.sidebarChatItemLayout;
			sidebarShowProjectPath = value.sidebarShowProjectPath;
		},
		get sidebarGroupingFields() {
			return normalizeSidebarGroupingFields(sidebarGroupingFields);
		},
		get sidebarInactivityDuration() {
			return sidebarInactivityDuration;
		},
		get sidebarGroupNestedProjectPaths() {
			return sidebarGroupNestedProjectPaths;
		},
		get sidebarChatItemLayout() {
			return sidebarChatItemLayout;
		},
		get sidebarShowProjectPath() {
			return sidebarShowProjectPath;
		},
		get sidebarSortMode() {
			return sidebarSortMode;
		},
		get sidebarSearchResultSort() {
			return sidebarSearchResultSort;
		},
		get reduceMotion() {
			return reduceMotion;
		},
		set(
			key: 'sidebarSortMode' | 'sidebarSearchResultSort',
			value: SidebarSortMode | ChatSearchSort,
		) {
			if (key === 'sidebarSortMode') {
				sidebarSortMode = value as SidebarSortMode;
				return;
			}
			if (key === 'sidebarSearchResultSort') {
				sidebarSearchResultSort = value as ChatSearchSort;
			}
		},
	} as never);

	setMinuteClock({ currentTime: new Date('2025-01-02T00:00:00.000Z') } as never);

	const providedCollapse = untrack(() => projectCollapse);
	const collapse = providedCollapse ?? new SidebarProjectCollapseStore();
	if (!providedCollapse) {
		onDestroy(() => {
			collapse.destroy();
			localStorage.removeItem(LOCAL_STORAGE_KEYS.sidebarProjectCollapse);
		});
	}
	setSidebarProjectCollapse(collapse);

	function createSidebarSearchContext(): SidebarSearchStore {
		return sidebarSearch ?? createDefaultSidebarSearchContext();
	}

	function createDefaultSidebarSearchContext(): SidebarSearchStore {
		return createSidebarSearchStore({
			getTranscriptSearchEnabled: () => true,
			getSearchResultSort: () => 'relevance',
			getChats: () => displayedChats,
			getSelectedChatId: () => selectedChatId,
			notifyError: (message) => {
				(getNotificationsContext() as { error?: (message: string) => void }).error?.(message);
			},
		});
	}

	const sidebarSearchContext = createSidebarSearchContext();
	setSidebarSearch(sidebarSearchContext);

	setModelCatalog({
		forExecutor() {
			return this;
		},
		supportsFork() {
			return true;
		},
		supportsForkWhileRunning() {
			return false;
		},
		supportsUpdateProjectPath() {
			return true;
		},
	} as never);

	setWorkspaceWindowDndTestContext();

	setChatSessions(
		untrack(() => chatSessions) ??
			({
				workflowRuns: [],
				sidebarOrder: [],
				get selectedChat() {
					return null;
				},
			} as never),
	);

	$effect(() => {
		if (!autoLoadSavedSearches) return;
		void sidebarSearchContext.loadSavedSearches();
	});
	const projectionInput = $derived({
		allChats: displayedChats,
		matchingChatIds: sidebarSearchContext.isFiltered
			? new Set(sidebarSearchContext.filteredChats.map((chat) => chat.id))
			: undefined,
		groupingFields: sidebarGroupingFields,
		nestDelegatedChats: sidebarNestDelegatedChats,
		separateArchivedBranches: sidebarSeparateArchivedBranches,
		hideIdleDelegatedChats: sidebarHideIdleDelegatedChats,
		idleDelegateVisibility: sidebarIdleDelegateVisibility,
		selectedChatId,
		currentTime: new Date('2025-01-02T00:00:00.000Z'),
		inactivityDuration: sidebarInactivityDuration,
		sortMode: sidebarSortMode,
		pinnedInsertPosition: 'top' as const,
		groupNestedProjectPaths: sidebarGroupNestedProjectPaths,
		collapsedProjectKeys: collapse.collapsedProjectKeys,
		expandedDelegationKeys: collapse.expandedDelegationKeys,
		collapseDelegatedChatsByDefault,
		isChatOptimisticallyArchived: (chatId: string) =>
			chatSessions?.isChatOptimisticallyArchived(chatId) ?? false,
	});
	const reorder = new SidebarOrderController({
		get input() {
			return projectionInput;
		},
		write: (request) => api.reorderChat(request),
		refresh: async () => {
			await onQuietRefresh();
			return true;
		},
		sort: (sortKey) => api.sortChatOrder({ sortKey }),
		onError: (_error, outcome) =>
			(getNotificationsContext() as { error: (message: string) => void }).error(
				sidebarOrderErrorMessage(outcome),
			),
	});
</script>

<Sidebar
	{reorder}
	onShowDisplay={(returnFocus) => {
		displayReturnFocus = returnFocus;
		displayOpen = true;
	}}
	projection={projectionOverride ?? reorder.projection}
	{workflowControls}
	chats={displayedChats}
	{selectedChatId}
	isLoading={chatSessions?.isLoadingChats ?? isLoading}
	rosterReady={chatSessions ? chatSessions.chatListStatus === 'ready' : true}
	chatListStatus={chatSessions?.chatListStatus ?? chatListStatus}
	chatListError={chatSessions ? chatSessions.chatListError : chatListError}
	onRetry={chatSessions ? () => chatSessions.refreshChats() : (onRetry ?? onQuietRefresh)}
	{isMobile}
	{onChatSelect}
	{onTileWorkingChats}
	{onNewChat}
	{onNewProjectChat}
	{onQuietRefresh}
	onRequestDeleteChat={() => {}}
	onRequestRenameChat={() => {}}
	onTogglePinned={() => {}}
	onToggleArchive={() => {}}
	isArchiveMutationPending={(chatId) => chatSessions?.isArchiveMutationPending(chatId) ?? false}
	startArchivingChats={(chatIds) =>
		chatSessions?.startArchivingChats(chatIds) ?? {
			chatIds: [],
			completion: Promise.resolve(),
		}}
	startUnarchivingChats={(chatIds) =>
		chatSessions?.startUnarchivingChats(chatIds) ?? {
			chatIds: [],
			completion: Promise.resolve(),
		}}
	onShowDetails={() => {}}
	onForkChat={() => {}}
	onShareChat={() => {}}
	onManageTags={() => {}}
	onShowScheduledPrompts={() => {}}
	onShowPreambles={() => {}}
	{onShowWorkflows}
	{onShowUsage}
	onShowSettings={() => {}}
	newWindowEdges={workspaceSplitAdmissions()}
/>

<SidebarSearchDialogs
	chats={displayedChats}
	onSelectResult={({ chatId }) => onChatSelect(chatId)}
	onSelectRun={() => {}}
/>

{#if displayOpen}<SidebarDisplayDialog
		returnFocus={displayReturnFocus}
		onClose={() => (displayOpen = false)}
	/>{/if}
