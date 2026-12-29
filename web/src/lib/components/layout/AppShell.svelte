<script lang="ts">
	import { guardInteractOutside } from '$lib/components/ui/interact-outside-guard.js';
	import { ArchiveUndoController } from '$lib/chat/actions/archive-undo-controller.js';
	import { onDestroy, onMount, tick, untrack, type ComponentProps } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { Dialog as DialogPrimitive } from 'bits-ui';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { gotoChat } from '$lib/chat/actions/chat-navigation.js';
	import { pendingScriptPolicyAndSettings } from '$lib/chat/conversation/script-policy-write-barrier.js';
	import Sidebar from '../sidebar/Sidebar.svelte';
	import ResizeHandle from './ResizeHandle.svelte';
	import BottomTabBar from '$lib/components/workspace/BottomTabBar.svelte';
	import WorkspaceRoot from '$lib/components/workspace/WorkspaceRoot.svelte';
	import NotificationHost from '$lib/components/shared/NotificationHost.svelte';
	import LazyDialog from '$lib/components/shared/LazyDialog.svelte';
	import type { MobileWorkspaceTabId } from '$lib/components/workspace/mobile-workspace-tabs';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
	import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';
	import {
		chatListDividerEdge,
		HOVER_CAPABLE_MEDIA_QUERY,
		type ChatListDock,
	} from '$lib/layout/desktop-layout.js';
	import { withMobileNavigationExtra } from '$lib/layout/mobile-navigation.js';

	const lazyWorkflowModal = () => import('../workflows/WorkflowModal.svelte');
	const lazySettings = () => import('../settings/Settings.svelte');
	const lazyScheduledEditor = () => import('../settings/ScheduledPromptEditorHost.svelte');
	const lazyScheduledPrompts = () => import('../settings/ScheduledPromptsDialog.svelte');
	const lazyPreambles = () => import('../preambles/PreamblesDialog.svelte');
	const lazyChatPreambleSelection = () => import('../preambles/ChatPreambleSelectionDialog.svelte');
	const lazySnippets = () => import('../snippets/SnippetsDialog.svelte');
	const lazyOnboardingWizard = () => import('../onboarding/OnboardingWizard.svelte');
	import {
		getWorkbenchCommands,
		getNavigation,
		getChatSessions,
		getAppShell,
		getWs,
		getLocalSettings,
		getNotifications,
		getSidebarSearch,
		getTerminalRegistry,
		getWorkspaceCoordinator,
		getWorkflowWorkspace,
		getConversationCommands,
		setChatDrafts,
		setNewChatPromptDrafts,
	} from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import { WsConnectionNotificationPresenter } from '$lib/ws/connection-notifications';
	import { focusedConversationTarget, resolveAdjacentChatId } from './app-shell-chat-navigation';
	import { bindAppShellRoute } from './app-shell-route-sync.svelte.js';
	import NewChatDialog from '../chat/new-chat/NewChatDialog.svelte';
	import FileDirtyUnloadGuard from '../files/FileDirtyUnloadGuard.svelte';
	import WorkspaceCloseGuard from '$lib/components/workspace/WorkspaceCloseGuard.svelte';
	import { bindMobileViewport, bindViewportWidth, measureEffectiveViewportWidth } from './mobile-viewport-binding';
	import { bindIosContextMenuSuppression } from './suppress-ios-context-menu.js';
	import { ChatActionController } from '$lib/components/chat/chat-action-controller.svelte';
	import { ChatActionDialogsState } from '$lib/components/chat/chat-action-dialogs-state.svelte';
	import AppShellChatDialogs from './AppShellChatDialogs.svelte';
	import SidebarSearchDialogs from '$lib/components/sidebar/search/SidebarSearchDialogs.svelte';
	import type {
		SearchResultNavigationPort,
		SearchResultSelection,
	} from '$lib/sidebar/search/search-result-navigation-controller.js';
	import { createAppShellSidebarOrder } from './app-shell-sidebar-order';
	import { AppShellSidebarWorkflows } from './app-shell-sidebar-workflows.svelte.js';
	import { createAppShellMobileDrawer } from './app-shell-mobile-drawer.js';
	import SidebarDisplayDialog from '../sidebar/SidebarDisplayDialog.svelte';
	import {
		SURFACE_KINDS,
		surfaceKind,
		workflowRunSurface,
		type WorkspaceWindowEdge,
	} from '$lib/workspace/surface-types.js';
	import type { WorkspaceSplitAdmissions } from '$lib/workspace/window-geometry-policy.js';
	import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
	import { NewChatPromptDraftStore } from '$lib/chat/new-chat/new-chat-prompt-draft.js';
	import { AppShellChatNavigationController } from './app-shell-chat-navigation-controller.svelte.js';
	import type { DrawerComposerSelection } from '$lib/stores/app-shell.svelte.js';
	import { ChatListAutohideState } from './chat-list-autohide-state.svelte.js';

	const commandRegistry = getWorkbenchCommands();
	const navigation = getNavigation();
	const sessions = getChatSessions();
	const appShell = getAppShell();
	const ws = getWs();
	const localSettings = getLocalSettings();
	const notifications = getNotifications();
	const sidebarSearch = getSidebarSearch();
	const workspace = getWorkspaceCoordinator();
	const terminals = getTerminalRegistry();
	const workflows = getWorkflowWorkspace();
	const conversationCommands = getConversationCommands();
	const hoverCapability = new MediaQuery(HOVER_CAPABLE_MEDIA_QUERY);
	const chatDrafts = new ChatDraftStore();
	setChatDrafts(chatDrafts);
	setNewChatPromptDrafts(new NewChatPromptDraftStore());
	const wsConnectionNotifications = new WsConnectionNotificationPresenter({
		notifications,
	});
	const chatActionDialogs = new ChatActionDialogsState();
	let sidebarDisplayOpen = $state(false);
	let sidebarDisplayReturnFocus = $state<(() => void) | undefined>();
	const sidebarOrder = createAppShellSidebarOrder();
	const sidebarWorkflows = new AppShellSidebarWorkflows({
		getChatProjection: () => sidebarOrder.projection.rowModel,
		getSelectedRunId: activeWorkflowRunId,
		openRun: openWorkflowRun,
		openChat: openSidebarChat,
	});
	const sidebarProjection = $derived(sidebarWorkflows.projection);
	const displayedSidebarChatIds = $derived(sidebarProjection.rowModel.visibleChatIds);
	let drawerContent = $state<HTMLElement | null>(null);
	const mobileDrawer = createAppShellMobileDrawer(handleChatSelect);
	const archiveUndo = new ArchiveUndoController(sessions, notifications);
	$effect(() => archiveUndo.reconcile());
	const chatActionController = new ChatActionController({
		get chats() {
			return sessions.orderedChats;
		},
		get displayedChatIds() {
			return displayedSidebarChatIds;
		},
		get selectedChatId() {
			return sessions.selectedChatId;
		},
		projectPathRevision: (chatId) => sessions.projectPathRevision(chatId),
		pendingSettings: (id) =>
			pendingScriptPolicyAndSettings(id, sessions.settingsMutations.pendingFor(id)),
		onQuietRefresh: quietRefresh,
		isArchiveMutationPending: (chatId) => sessions.isArchiveMutationPending(chatId),
		startArchivingChats: (chatIds) => archiveUndo.startArchivingChats(chatIds),
		startUnarchivingChats: (chatIds) => archiveUndo.startUnarchivingChats(chatIds),
		onSelectChat: handleChatSelect,
		onOpenForkedChat: handleOpenForkedChat,
		onNewChat: handleNewChat,
		onDeleteChat: handleChatDelete,
		onRenameChat: handleChatRenamed,
		onProjectPathUpdated: (chatId, patch) => sessions.patchChat(chatId, patch),
		onUpsertServerChat: (entry) => sessions.upsertServerChat(entry),
		replaceChatTags: (input) => sessions.replaceChatTags(input),
		onReloadChat: handleReloadChat,
		notifyError(message) {
			notifications.error(message);
		},
		showProgress(key, message) {
			notifications.info(message, { key, timeoutMs: null });
			return () => notifications.dismissKey(key);
		},
		requestComposerFocus() {
			appShell.requestComposerFocus();
		},
		requestSidebarRecenter() {
			appShell.requestSidebarRecenterToSelected();
		},
	});

	let isMobile = $derived(workspace.isMobile);
	let viewportWidth = $state<number | undefined>(measureEffectiveViewportWidth());
	const mobileBreakpointMatches = $derived(
		viewportWidth === undefined ? undefined : viewportWidth <= 768,
	);
	let mobileKeyboardVisible = $state(false);
	let viewportOccluded = $state(false);
	let sidebarPreviewWidth = $state<number | null>(null);
	const sidebarWidth = $derived(sidebarPreviewWidth ?? localSettings.sidebarWidth);
	let searchResultNavigation: SearchResultNavigationPort | null = null;
	let searchSelectionVersion = 0;
	const workspaceFullscreen = $derived(
		!isMobile && workspace.layout.snapshot.fullscreenWindowId !== null,
	);
	const newWindowEdges = $derived<WorkspaceSplitAdmissions>(
		workspace.resolveSplitAdmissions(workspace.currentWindowId),
	);
	const hideChatList = $derived(
		workspaceFullscreen &&
			(localSettings.fullscreenCoversSidebar ||
				localSettings.chatListAutohide ||
				workspace.windowCount === 1),
	);
	const chatListAutohideActive = $derived(
		!isMobile && !hideChatList && localSettings.chatListAutohide && hoverCapability.current,
	);
	const chatListAutohide = new ChatListAutohideState({
		get active() {
			return chatListAutohideActive;
		},
	});
	const desktopChatListHidden = $derived(hideChatList || chatListAutohide.collapsed);
	let desktopChatListPanelElement = $state<HTMLElement | null>(null);
	let chatListRevealTrigger = $state<HTMLButtonElement | null>(null);
	const mobileActiveDescriptor = $derived(
		workspace.layout.surface(workspace.layout.snapshot.mobileActiveSurfaceId),
	);
	const mobileActiveTab = $derived.by<MobileWorkspaceTabId>(() => {
		const surface = mobileActiveDescriptor;
		if (surface?.type === 'terminal' || surface?.type === 'terminal-launcher') return 'terminal';
		if (surface?.type === 'chat') return 'chat';
		if (surface?.type === 'singleton') {
			if (surface.kind === 'git' || surface.kind === 'files') {
				return surface.kind;
			}
		}
		return 'chat';
	});
	const mobileNavigationExtras = $derived(
		terminals.orderedSessions.length > 0
			? withMobileNavigationExtra(localSettings.mobileNavigationExtras, 'terminal', true)
			: localSettings.mobileNavigationExtras,
	);
	const hidesMobileTabBar = $derived(
		mobileActiveDescriptor
			? SURFACE_KINDS[surfaceKind(mobileActiveDescriptor)].phoneNavigation !== 'tab-bar'
			: false,
	);
	const showMobileBottomBar = $derived(isMobile && !mobileKeyboardVisible && !hidesMobileTabBar);
	let notificationDesktopInlineStartPx = $derived(
		!isMobile && !hideChatList && !chatListAutohideActive && localSettings.chatListDock === 'left'
			? sidebarWidth + 16
			: 16,
	);
	const sidebarMounted = $derived(!isMobile || appShell.sidebarOpen);
	const chatNavigation = new AppShellChatNavigationController({
		get routeChatId() {
			return page.params.id as string | undefined;
		},
		get selectedChatId() {
			return sessions.selectedChatId;
		},
		get isLoadingChats() {
			return sessions.isLoadingChats;
		},
		get focusedChatId() {
			return workspace.focusedChatId;
		},
		hasChat: (chatId) => sessions.hasChat(chatId),
		showChatInCurrentWindow: (chatId) => workspace.showChatInCurrentWindow(chatId),
		setSelectedChatId: (chatId) => sessions.setSelectedChatId(chatId),
		navigateToChat: gotoChat,
		navigateToBareRoute: () => goto(resolve('/')),
		requestComposerFocus: (selection) => appShell.requestComposerFocus(selection),
		requestSidebarRecenter: () => appShell.requestSidebarRecenterToSelected(),
		reportOpenError: reportWorkspaceOpenError,
		reportDeleteError: (error) => {
			notifications.error(
				error instanceof Error ? error.message : m.notifications_delete_chat_failed(),
			);
		},
	});

	bindAppShellRoute(chatNavigation);

	$effect(() => {
		const matches = mobileBreakpointMatches;
		if (matches === undefined) return;
		let cancelled = false;
		let retryTimer: ReturnType<typeof setTimeout> | null = null;

		function transitionBreakpoint(matches: boolean): Promise<void> {
			if (matches) return workspace.enterMobilePresentation();
			const transition = workspace.exitMobilePresentation();
			appShell.setSidebarOpen(false);
			return transition;
		}

		void untrack(() => transitionBreakpoint(matches)).catch(() => {
			if (cancelled) return;
			retryTimer = setTimeout(() => {
				retryTimer = null;
				if (cancelled) return;
				void untrack(() => transitionBreakpoint(matches)).catch(() => undefined);
			}, 0);
		});

		return () => {
			cancelled = true;
			if (retryTimer) clearTimeout(retryTimer);
		};
	});

	$effect(() => {
		if (isMobile && !appShell.sidebarOpen) sidebarSearch.resetDialogs();
	});

	$effect(() => {
		const unbindViewport = bindMobileViewport((metrics) => {
			mobileKeyboardVisible = metrics.keyboardVisible;
			viewportOccluded = metrics.viewportOccluded;
			appShell.keyboardHeight = metrics.keyboardHeight;
		});
		if (!unbindViewport) return;
		return () => {
			unbindViewport();
			mobileKeyboardVisible = false;
			viewportOccluded = false;
			appShell.keyboardHeight = 0;
		};
	});

	function quietRefresh() {
		return sessions.quietRefreshChats();
	}

	$effect(() => {
		const status = ws.connectionStatus;
		return untrack(() => wsConnectionNotifications.observe(status));
	});

	$effect(() => bindIosContextMenuSuppression());

	onMount(() => {
		void sessions.refreshChats();
		return bindViewportWidth((width) => {
			viewportWidth = width;
		});
	});

	function handleChatSelect(chatId: string, drawerSelection?: DrawerComposerSelection): void {
		cancelSearchResultNavigation();
		void chatNavigation.showChatInCurrentWindow(chatId, { navigate: true, drawerSelection });
	}

	function activeWorkflowRunId(): string | null {
		const target = focusedConversationTarget({
			snapshot: workspace.layout.snapshot,
			currentWindowId: workspace.currentWindowId,
			isMobile: workspace.isMobile,
			hasChat: (chatId) => sessions.hasChat(chatId),
		});
		return target?.kind === 'run' ? target.runId : null;
	}

	function openSidebarChat(chatId: string): void {
		if (isMobile) mobileDrawer.selectChat(chatId);
		else handleChatSelect(chatId);
	}

	function openWorkflowRun(runId: string): void {
		cancelSearchResultNavigation();
		const ownerEpoch = workflows.ownerEpoch;
		void (async () => {
			if (isMobile) {
				mobileDrawer.close();
				await tick();
			}
			if (workflows.ownerEpoch !== ownerEpoch) return;
			await workspace.openWorkflowSurface(workflowRunSurface(runId));
		})().catch(reportWorkspaceOpenError);
	}

	function cancelSearchResultNavigation(): void {
		searchSelectionVersion++;
		searchResultNavigation?.cancel();
	}

	function handleRegisterSearchNavigation(port: SearchResultNavigationPort): () => void {
		searchResultNavigation = port;
		return () => {
			port.cancel();
			if (searchResultNavigation === port) {
				searchSelectionVersion++;
				searchResultNavigation = null;
			}
		};
	}

	async function handleSearchResultSelect(selection: SearchResultSelection): Promise<void> {
		cancelSearchResultNavigation();
		const version = searchSelectionVersion;
		const port = searchResultNavigation;
		if (isMobile) mobileDrawer.close();
		await tick();
		if (version !== searchSelectionVersion || port !== searchResultNavigation) return;
		if (!port) {
			notifications.error(m.sidebar_search_target_failed());
			return;
		}
		await port.open(selection);
	}

	function reportWorkspaceOpenError(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	function handleOpenChatInNewWindow(chatId: string, edge?: WorkspaceWindowEdge): void {
		void workspace.openChatInNewWindow(chatId, undefined, edge).catch(reportWorkspaceOpenError);
	}

	function handleOpenForkedChat(chatId: string, sourceChatId: string): void {
		void workspace
			.openForkedChat(chatId, sourceChatId, localSettings.forkOpenPlacement)
			.catch(reportWorkspaceOpenError);
	}

	function handleNewChat() {
		openNewChatDialog();
	}

	function openNewChatDialog(seed?: NewChatDialogSeed): void {
		if (isMobile) {
			appShell.setSidebarOpen(false);
		}
		appShell.openNewChatDialog(seed);
	}

	function navigateChatAdjacent(offset: -1 | 1) {
		const targetId = resolveAdjacentChatId({
			selectedChatId: sessions.selectedChatId,
			displayedChatIds: sidebarMounted ? displayedSidebarChatIds : null,
			displayedRows: sidebarMounted ? sidebarProjection.rowModel.rows : undefined,
			fallbackOrder: sessions.order,
			offset,
		});
		if (!targetId) return;
		void chatNavigation.showChatInCurrentWindow(targetId, { navigate: true });
	}

	function locallyDeleteChat(chatId: string) {
		if (!sessions.hasChat(chatId)) return;
		const wasSelected = sessions.selectedChatId === chatId;
		const index = sessions.order.indexOf(chatId);
		const neighborId = sessions.order[index - 1] ?? sessions.order[index + 1] ?? null;
		void chatNavigation.reconcileDeletedChat({
			chatId,
			wasSelected,
			neighborId,
			removeLocal: () => {
				sessions.removeChat(chatId);
				chatDrafts.discardChat(chatId);
			},
			clearPresentation: () => workspace.clearDeletedChat(chatId),
		});
	}

	function handleChatDelete(chatId: string) {
		locallyDeleteChat(chatId);
		return sessions.deleteRemoteChat(chatId);
	}

	async function handleChatRenamed(chatId: string, newTitle: string): Promise<void> {
		await sessions.renameChat(chatId, newTitle);
	}

	async function handleReloadChat(chatId: string): Promise<void> {
		const conversation = conversationCommands.current;
		if (!conversation) {
			throw new Error(m.sidebar_chats_reload_view_unavailable());
		}
		await conversation.reload(chatId);
		await quietRefresh();
	}

	async function handleMobileTabChange(tab: MobileWorkspaceTabId): Promise<void> {
		try {
			if (tab === 'chat') {
				await workspace.focusChat();
			} else if (tab === 'terminal') {
				await workspace.focusMostRecentTerminalOrCreate();
			} else if (tab === 'workflows') {
				workflows.showLibrary();
			} else {
				await workspace.focusMobileSingleton(tab);
			}
		} catch (error) {
			const fallback = tab === 'terminal' ? m.terminal_create_failed() : m.workspace_open_failed();
			notifications.error(error instanceof Error ? error.message : fallback);
		}
	}

	async function handleShowUsage(): Promise<void> {
		if (isMobile) mobileDrawer.close();
		await tick();
		try {
			await workspace.openSingleton('usage');
		} catch (error) {
			notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
		}
	}

	async function openWorkflows(): Promise<void> {
		if (isMobile) mobileDrawer.close();
		await tick();
		try {
			workflows.showLibrary();
		} catch (error) {
			notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
		}
	}

	function requestDeleteChat(chat: ChatSessionRecord): void {
		chatActionDialogs.requestDelete(chat, m.sidebar_chats_new_chat());
	}

	function requestRenameChat(chat: ChatSessionRecord): void {
		chatActionDialogs.requestRename(chat, m.sidebar_chats_new_chat());
	}

	function requestDetailsChat(chat: ChatSessionRecord): void {
		chatActionDialogs.requestDetails(chat, m.sidebar_chats_new_chat());
		void chatActionController.loadDetails(chat.id, chatActionDialogs);
	}

	function requestShareChat(chat: ChatSessionRecord): void {
		chatActionDialogs.requestShare(chat, m.sidebar_chats_new_chat());
	}

	function requestProjectPathChat(chat: ChatSessionRecord): void {
		chatActionDialogs.requestProjectPath(chat, m.sidebar_chats_new_chat());
	}

	function requestTagsChat(chat: ChatSessionRecord): void {
		chatActionDialogs.requestTags(chat, m.sidebar_chats_new_chat());
	}

	const workspaceChatActions = {
		requestDelete: requestDeleteChat,
		requestRename: requestRenameChat,
		requestDetails: requestDetailsChat,
		requestShare: requestShareChat,
		requestProjectPath: requestProjectPathChat,
		requestParent: (chat: ChatSessionRecord) =>
			chatActionDialogs.requestParent(chat, m.sidebar_chats_new_chat()),
		toggleArchive(chat: ChatSessionRecord): void {
			void chatActionController.toggleArchive(chat.id);
		},
		configurePreambles(chat: ChatSessionRecord, transcriptViewId: string): void {
			appShell.openChatPreambleSelection(chat.id, transcriptViewId);
		},
		fork(chat: ChatSessionRecord): void {
			void chatActionController.forkChat(chat.id);
		},
		reload(chat: ChatSessionRecord): void {
			void chatActionController.reloadChat(chat.id);
		},
	};

	onMount(() => {
		const unsubscribers = [
			appShell.onNewChatRequested(() => handleNewChat()),
			appShell.onRenameSelectedChatRequested(() => {
				const runId = workspace.focusOwner.kind === 'chat-list' ? activeWorkflowRunId() : null;
				if (runId) {
					appShell.requestRenameRun(runId);
					return;
				}
				const selected = sessions.selectedChat;
				if (selected) requestRenameChat(selected);
			}),
			appShell.onDeleteSelectedChatRequested(() => {
				if (workspace.focusOwner.kind === 'chat-list' && activeWorkflowRunId()) return;
				const selected = sessions.selectedChat;
				if (selected) requestDeleteChat(selected);
			}),
			navigation.onNavigateChatAboveRequested(() => navigateChatAdjacent(-1)),
			navigation.onNavigateChatBelowRequested(() => navigateChatAdjacent(1)),
		];
		return () => {
			for (const unsubscribe of unsubscribers) unsubscribe();
		};
	});

	onMount(() =>
		commandRegistry.registerChatNavigation({
			get recentChats() {
				return sessions.recentChats;
			},
			hasChat: (id) => sessions.hasChat(id),
			open: (id) => chatNavigation.showChatInCurrentWindow(id, { navigate: true }),
		}),
	);
	onMount(() => chatDrafts.mountPersistenceLifecycle());
	onDestroy(() => {
		sidebarOrder.destroy();
		archiveUndo.destroy();
		chatNavigation.destroy();
		chatDrafts.destroy();
	});

	function handleDesktopChatListFocus(): void {
		workspace.noteChatListFocus();
	}

	function handleDesktopChatListKeydown(event: KeyboardEvent): void {
		if (event.key !== 'Escape' || !chatListAutohide.revealed) return;
		event.preventDefault();
		event.stopPropagation();
		chatListAutohide.collapse();
		chatListRevealTrigger?.focus();
	}

	async function revealChatListFromTrigger(): Promise<void> {
		chatListAutohide.reveal();
		await tick();
		if (chatListAutohide.revealed) desktopChatListPanelElement?.focus();
	}

	function collapseAutohiddenChatListOnWorkspaceInteraction(node: HTMLElement): () => void {
		function handlePointerEnter(): void {
			chatListAutohide.collapseUnlessEngaged(desktopChatListPanelElement);
		}

		function handlePointerDown(): void {
			if (chatListAutohide.active) chatListAutohide.collapse();
		}

		node.addEventListener('pointerenter', handlePointerEnter);
		node.addEventListener('pointerdown', handlePointerDown);
		return () => {
			node.removeEventListener('pointerenter', handlePointerEnter);
			node.removeEventListener('pointerdown', handlePointerDown);
		};
	}

	const sidebarActions = {
		onNewChat: handleNewChat,
		onNewProjectChat: (project) => openNewChatDialog({ project }),
		onLocallyDeleteChat: locallyDeleteChat,
		onQuietRefresh: quietRefresh,
		onRequestDeleteChat: requestDeleteChat,
		onRequestRenameChat: requestRenameChat,
		onTogglePinned: (id) => chatActionController.togglePinned(id),
		onToggleArchive: (id) => chatActionController.toggleArchive(id),
		isArchiveMutationPending: (id) => sessions.isArchiveMutationPending(id),
		startArchivingChats: (chatIds) => archiveUndo.startArchivingChats(chatIds),
		startUnarchivingChats: (chatIds) => archiveUndo.startUnarchivingChats(chatIds),
		onShowDetails: requestDetailsChat,
		onForkChat: (id) => chatActionController.forkChat(id),
		onShareChat: requestShareChat,
		onManageTags: requestTagsChat,
		onTileWorkingChats: (chatIds) => workspace.tileChats(chatIds),
		onShowScheduledPrompts: () => appShell.openScheduledPrompts(),
		onShowPreambles: () => appShell.openPreambles(),
		onShowSnippets: () => appShell.openSnippets(),
		onShowWorkflows: () => void openWorkflows(),
		onShowUsage: () => void handleShowUsage(),
		onShowSettings: () => appShell.openSettings(),
	} satisfies Partial<ComponentProps<typeof Sidebar>>;

	async function viewWorkflowRuns(definitionId: string): Promise<void> {
		workflows.closeLibrary();
		sidebarSearch.applyQuery(`workflow:id:${definitionId}`);
		if (isMobile) {
			appShell.setSidebarOpen(true);
			return;
		}
		try {
			const fullscreen = workspace.layout.snapshot.fullscreenWindowId;
			if (fullscreen && hideChatList) await workspace.exitWindowFullscreen(fullscreen);
			await revealChatListFromTrigger();
		} catch (error) {
			notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
		}
	}
</script>

{#if workflows.libraryOpen}
	<LazyDialog
		load={lazyWorkflowModal}
		label={m.workflow_sidebar_title()}
		onClose={() => workflows.closeLibrary()}
	>
		{#snippet children({ default: WorkflowModal })}
			<WorkflowModal
				presentation={isMobile ? 'mobile' : workspace.currentWindowId}
				onviewruns={viewWorkflowRuns}
			/>
		{/snippet}
	</LazyDialog>
{/if}

{#snippet sidebarContent(isMobile: boolean, onChatSelect: (chatId: string) => void)}
	<Sidebar
		actionsHidden={!isMobile && desktopChatListHidden}
		projection={sidebarProjection}
		workflowControls={sidebarWorkflows.controls}
		reorder={sidebarOrder}
		onShowDisplay={(returnFocus) => {
			sidebarDisplayReturnFocus = returnFocus;
			sidebarDisplayOpen = true;
		}}
		chats={sessions.orderedChats}
		selectedChatId={sessions.selectedChatId}
		isLoading={sessions.isLoadingChats}
		rosterReady={sessions.chatListStatus === 'ready'}
		chatListStatus={sessions.chatListStatus}
		chatListError={sessions.chatListError}
		onRetry={() => sessions.retryChatList()}
		{isMobile}
		{onChatSelect}
		{...sidebarActions}
		onOpenChatInNewWindow={isMobile ? undefined : handleOpenChatInNewWindow}
		{newWindowEdges}
	/>
{/snippet}
{#if sidebarDisplayOpen}
	<SidebarDisplayDialog
		returnFocus={sidebarDisplayReturnFocus}
		onClose={() => (sidebarDisplayOpen = false)}
	/>
{/if}

{#snippet desktopChatList(dock: ChatListDock)}
	{@const dividerEdge = chatListDividerEdge(dock)}
	<div
		data-workspace-chat-list
		onfocusin={handleDesktopChatListFocus}
		onpointerdown={() => workspace.noteChatListFocus()}
		onpointerenter={() => chatListAutohide.reveal()}
		onkeydown={handleDesktopChatListKeydown}
		class={[
			'relative z-50 h-full shrink-0',
			hideChatList ? 'overflow-hidden' : 'overflow-visible',
		]}
		class:order-first={dock === 'left'}
		class:order-last={dock === 'right'}
		class:pointer-events-none={hideChatList}
		style:width={hideChatList || chatListAutohide.active ? '0px' : `${sidebarWidth}px`}
		aria-hidden={hideChatList}
		inert={hideChatList}
	>
		{#if chatListAutohide.active}
			<button
				bind:this={chatListRevealTrigger}
				type="button"
				class="absolute inset-y-0 z-30 w-2.5 bg-transparent outline-none hover:bg-accent/30 focus-visible:bg-accent/30 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
				class:start-0={dock === 'left'}
				class:end-0={dock === 'right'}
				onclick={() => void revealChatListFromTrigger()}
				aria-controls="desktop-chat-list-panel"
				aria-expanded={chatListAutohide.revealed}
				aria-label={m.layout_show_chat_list()}
			></button>
		{/if}
		<div
			bind:this={desktopChatListPanelElement}
			id="desktop-chat-list-panel"
			data-workspace-chat-list-panel
			data-divider-edge={hideChatList ? undefined : dividerEdge}
			class={[
				'h-full border-border bg-card outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset',
				chatListAutohide.active ? 'absolute inset-y-0 z-40 shadow-2xl' : 'relative',
				chatListAutohide.active &&
					!localSettings.reduceMotion &&
					'transition-transform duration-150',
				chatListAutohide.collapsed && dock === 'left' && '-translate-x-full',
				chatListAutohide.collapsed && dock === 'right' && 'translate-x-full',
			]}
			class:start-0={chatListAutohide.active && dock === 'left'}
			class:end-0={chatListAutohide.active && dock === 'right'}
			class:border-s={dividerEdge === 'start' && !hideChatList}
			class:border-e={dividerEdge === 'end' && !hideChatList}
			style:width={chatListAutohide.active ? `${sidebarWidth}px` : undefined}
			tabindex="-1"
			aria-hidden={desktopChatListHidden}
			inert={desktopChatListHidden}
		>
			<div class="h-full w-full overflow-hidden">
				{@render sidebarContent(false, handleChatSelect)}
			</div>
			{#if !hideChatList}
				<ResizeHandle
					edge={dividerEdge}
					width={sidebarWidth}
					onPreview={(width) => (sidebarPreviewWidth = width)}
					onCommit={(width) => localSettings.set('sidebarWidth', width)}
				/>
			{/if}
		</div>
	</div>
{/snippet}

<div class="app-standalone-top-inset" aria-hidden="true"></div>

<div
	class="app-shell flex overflow-hidden bg-background text-foreground"
	class:mobile-shell={isMobile}
	class:pb-safe={isMobile && !showMobileBottomBar && !mobileKeyboardVisible && !viewportOccluded}
	class:flex-col={isMobile}
>
	<div class="app-shell-content flex min-h-0 min-w-0 flex-1 overflow-hidden">
		{#if !isMobile}
			{@render desktopChatList(localSettings.chatListDock)}
		{/if}
		<div
			data-workspace-content
			class="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
			{@attach collapseAutohiddenChatListOnWorkspaceInteraction}
		>
			<div class="min-h-0 flex-1 overflow-hidden">
				<WorkspaceRoot
					{isMobile}
					onRegisterSearchNavigation={handleRegisterSearchNavigation}
					chatActions={workspaceChatActions}
				/>
			</div>
			{#if showMobileBottomBar}
				<BottomTabBar
					activeItem={mobileActiveTab}
					extras={mobileNavigationExtras}
					onTabChange={handleMobileTabChange}
					onMenuClick={mobileDrawer.toggle}
				/>
			{/if}
		</div>
	</div>
</div>

{#if isMobile}
	<DialogPrimitive.Root
		open={appShell.sidebarOpen}
		onOpenChange={(open) => {
			if (!open) mobileDrawer.close();
		}}
	>
		<DialogPrimitive.Overlay
			class="fixed inset-0 z-40 transient-backdrop"
			onclick={mobileDrawer.close}
		/>
		<DialogPrimitive.Content
			bind:ref={drawerContent}
			onInteractOutside={guardInteractOutside(() => drawerContent)}
			data-mobile-sidebar-drawer
			data-workspace-chat-list
			aria-label={m.layout_chat_list()}
			class="fixed top-[var(--app-viewport-offset-top,0px)] left-[var(--app-viewport-offset-left,0px)] z-50 h-[var(--app-shell-height,100dvh)] w-[calc(var(--app-width,100%)*0.85)] max-w-sm bg-card text-foreground pt-[var(--app-top-inset,0px)] pb-[env(safe-area-inset-bottom,0px)] pl-[max(0px,calc(env(safe-area-inset-left,0px)-var(--app-viewport-offset-left,0px)))] shadow-2xl"
			onOpenAutoFocus={mobileDrawer.captureReturnTarget}
			onCloseAutoFocus={mobileDrawer.onCloseAutoFocus}
			onfocusin={() => workspace.noteChatListFocus()}
			onpointerdown={mobileDrawer.onPointerDown}
			{@attach appShell.sidebarOpen ? mobileDrawer.layer : undefined}
		>
			{@render sidebarContent(true, mobileDrawer.selectChat)}
		</DialogPrimitive.Content>
	</DialogPrimitive.Root>
{/if}

<SidebarSearchDialogs
	chats={sessions.orderedChats}
	onSelectResult={handleSearchResultSelect}
	onSelectRun={(runId) => openWorkflowRun(runId)}
/>

<AppShellChatDialogs {chatActionDialogs} {chatActionController} {isMobile} />

<NewChatDialog />
<FileDirtyUnloadGuard />
<WorkspaceCloseGuard />
<NotificationHost {notifications} desktopInlineStartPx={notificationDesktopInlineStartPx} />

{#if appShell.showSettings}
	<LazyDialog
		load={lazySettings}
		label={m.settings_title()}
		onClose={() => appShell.closeSettings()}
	>
		{#snippet children({ default: Settings })}
			<Settings />
		{/snippet}
	</LazyDialog>
{/if}

{#if appShell.showScheduledPrompts}
	<LazyDialog
		load={lazyScheduledPrompts}
		label={m.scheduled_prompts_title()}
		onClose={() => appShell.closeScheduledPrompts()}
	>
		{#snippet children({ default: ScheduledPromptsDialog })}
			<ScheduledPromptsDialog />
		{/snippet}
	</LazyDialog>
{/if}

{#if appShell.scheduledPromptEditor}
	{@const request = appShell.scheduledPromptEditor}
	{#key request}
		<LazyDialog
			load={lazyScheduledEditor}
			label={request.kind === 'create' ? m.scheduled_prompts_add_title() : m.scheduled_prompts_edit_title()}
			onClose={() => appShell.closeScheduledPromptEditor(request)}
		>
			{#snippet children({ default: Editor })}
				<Editor {request} onClose={() => appShell.closeScheduledPromptEditor(request)} />
			{/snippet}
		</LazyDialog>
	{/key}
{/if}

{#if appShell.showPreambles}
	<LazyDialog
		load={lazyPreambles}
		label={m.preambles_title()}
		onClose={() => appShell.closePreambles()}
	>
		{#snippet children({ default: PreamblesDialog })}
			<PreamblesDialog />
		{/snippet}
	</LazyDialog>
{/if}

{#if appShell.chatPreambleSelectionTarget}
	<LazyDialog
		load={lazyChatPreambleSelection}
		label={m.preamble_selection_dialog_title()}
		onClose={() => appShell.closeChatPreambleSelection()}
	>
		{#snippet children({ default: ChatPreambleSelectionDialog })}
			<ChatPreambleSelectionDialog />
		{/snippet}
	</LazyDialog>
{/if}

{#if appShell.showSnippets}
	<LazyDialog
		load={lazySnippets}
		label={m.snippets_title()}
		onClose={() => appShell.closeSnippets()}
	>
		{#snippet children({ default: SnippetsDialog })}
			<SnippetsDialog />
		{/snippet}
	</LazyDialog>
{/if}

{#if appShell.showOnboardingWizard}
	<LazyDialog
		load={lazyOnboardingWizard}
		label={m.onboarding_wizard_title()}
		onClose={() => appShell.closeOnboardingWizard()}
	>
		{#snippet children({ default: OnboardingWizard })}
			<OnboardingWizard />
		{/snippet}
	</LazyDialog>
{/if}
