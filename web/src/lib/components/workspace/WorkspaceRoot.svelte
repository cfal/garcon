<script lang="ts">
	import type { ComposerAvailabilityNoticePresentation } from '$lib/chat/composer/composer-availability.js';
	import { onDestroy, untrack } from 'svelte';
	import ChatSurface from '$lib/components/chat/ChatSurface.svelte';
	import ChatEmptyState from '$lib/components/chat/ChatEmptyState.svelte';
	import ChatLoadingState from '$lib/components/chat/ChatLoadingState.svelte';
	import ConversationPanel from '$lib/components/chat/ConversationPanel.svelte';
	import { resolveChatSurfacePresentation } from '$lib/components/chat/chat-surface-presentation.js';
	import CurrentChatMenuItems from '$lib/components/layout/CurrentChatMenuItems.svelte';
	import TerminalWindowMenuItems from '$lib/components/terminal/TerminalWindowMenuItems.svelte';
	import TerminalRenameDialog from '$lib/components/terminal/TerminalRenameDialog.svelte';
	import NewBranchModal from '$lib/components/git/NewBranchModal.svelte';
	import type { MenuPrimitives } from '$lib/components/ui/menu-primitives.js';
	import PortableSurfaceFrame from './PortableSurfaceFrame.svelte';
	import WorkspaceWindow from './WorkspaceWindow.svelte';
	import WorkspaceWindowResizer from './WorkspaceWindowResizer.svelte';
	import { workspaceWindowTitlebarMetrics } from './workspace-window-chrome.js';
	import { displayDensityScale, uiZoomScale } from '$lib/theme/display-scale.js';
	import { WorkspaceRootState } from './workspace-root-state.svelte.js';
	import {
		getChatSessions,
		getAuth,
		getScheduledPrompts,
		getNotifications,
		getSidebarSearch,
		setTicketSourceNavigation,
		getGitBranchActions,
		getGitQuickSummary,
		getExecutors,
		getAppShell,
		getChatProcessingReconciler,
		getModelCatalog,
		getLocalSettings,
		getProjectResolution,
		getTerminalRegistry,
		getWorkspaceCoordinator,
		getWorkspaceHostGeometry,
		setConversationUi,
		setConversationLifecycles,
		setConversationPanels,
		getConversationCommands,
		type WorkspaceChatActions,
	} from '$lib/context';
	import { canUseForkAction } from '$lib/chat/actions/fork-at-message-action.js';
	import { TicketSourceNavigationController } from '$lib/tickets/navigation/ticket-source-navigation-controller.js';
	import { TranscriptNavigationController } from '$lib/chat/actions/transcript-navigation-controller.js';
	import {
		SearchResultNavigationController,
		type SearchResultNavigationPort,
	} from '$lib/sidebar/search/search-result-navigation-controller.js';
	import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
	import { INITIAL_VISIBLE_MESSAGES } from '$lib/chat/transcript/active-transcript-state.svelte.js';
	import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
	import { AsyncQuestionController } from '$lib/chat/conversation/async-question-controller.svelte.js';
	import { setAsyncQuestionController } from '$lib/chat/conversation/async-question-context.js';
	import { ConversationLifecycleRegistry } from '$lib/chat/conversation/conversation-lifecycle-registry.svelte.js';
	import {
		ConversationPanelRegistry,
		type ConversationPanelDescriptor,
	} from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
	import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
	import {
		ScriptPermissionDenialNavigationController,
		setScriptPermissionDenialNavigation,
	} from '$lib/chat/conversation/script-permission-denial-navigation.svelte.js';
	import type { GitQuickProjectLease } from '$lib/git/surface/git-quick-summary.svelte.js';
	import { composerStatusBarNeedsGit } from '$lib/chat/composer/composer-status-bar.js';
	import {
		chatViewSurfaceId,
		type ChatViewSurfaceDescriptor,
		type WorkspacePartitionNode,
		type WorkspaceWindowId,
	} from '$lib/workspace/surface-types.js';
	import { CANONICAL_WINDOW_ID } from '$lib/workspace/canonical-layout.js';
	import {
		computeWindowRects,
		windowNodeById,
		type WorkspaceWindowRect,
	} from '$lib/workspace/window-tree.js';
	import type { ChatDraftAppendResult } from '$lib/chat/composer/chat-draft-append.js';
	import FileDialogHost from '$lib/components/files/FileDialogHost.svelte';
	import WorkspaceConversationHost from './WorkspaceConversationHost.svelte';
	import { retainedChatSurfaceIds } from './retained-chat-surfaces.js';
	import { ComposerSwitchBridge } from './composer-switch-bridge.svelte.js';
	import { createWorkspaceSurfaceCatalog } from './workspace-surface-catalog.svelte.js';
	import {
		renderedPortablePresentations,
		visibleChatPresentations,
		fullscreenHiddenChatPresentations,
		visiblePortablePresentations,
	} from '$lib/workspace/visible-presentations.js';
	import * as m from '$lib/paraglide/messages.js';
	import { projectTargetKey, type ProjectTarget } from '$shared/project-resolution';

	let {
		isMobile,
		onRegisterSearchNavigation,
		chatActions,
	}: {
		isMobile: boolean;
		onRegisterSearchNavigation?: (port: SearchResultNavigationPort) => () => void;
		chatActions: WorkspaceChatActions;
	} = $props();

	const workspace = getWorkspaceCoordinator();
	const hostGeometry = getWorkspaceHostGeometry();
	const terminals = getTerminalRegistry();
	const sessions = getChatSessions();
	const modelCatalog = getModelCatalog();
	const localSettings = getLocalSettings();
	const projectResolution = getProjectResolution();
	const gitBranchActions = getGitBranchActions();
	const gitQuickSummary = getGitQuickSummary();
	const executors = getExecutors();
	const appShell = getAppShell();
	const conversationCommands = getConversationCommands();
	setScriptPermissionDenialNavigation(
		new ScriptPermissionDenialNavigationController({ appShell, executors }),
	);
	const processingReconciler = getChatProcessingReconciler();
	const chatTranscriptCache = new ChatTranscriptCache({ limit: INITIAL_VISIBLE_MESSAGES });
	const conversationUi: ConversationUiState = new ConversationUiState(
		(chatId, control) => conversationPanels.reconcileQueuedSteers(chatId, control),
		(chatId, kind, text) => conversationPanels.appendLocalNotice(chatId, kind, text, 'steer'),
	);
	const asyncQuestions = new AsyncQuestionController(undefined, (chatId) =>
		conversationPanels.clearNotices(chatId),
	);
	setAsyncQuestionController(asyncQuestions);
	setConversationUi(conversationUi);
	const conversationLifecycles = new ConversationLifecycleRegistry({
		sessions,
		processing: processingReconciler,
		conversationUi,
	});
	setConversationLifecycles(conversationLifecycles);
	const conversationTranscriptOverlays = new ConversationTranscriptOverlayStore();
	const conversationPanels = new ConversationPanelRegistry({
		cache: chatTranscriptCache,
		lifecycle: conversationLifecycles,
		overlays: conversationTranscriptOverlays,
		getComposerAnchorSurfaceId: () => workspace.composerAnchorSurfaceId,
		getSelectedChatId: () => sessions.selectedChatId,
		combineMessages: untrack(() => localSettings.combineToolUseMessages),
	});
	setConversationPanels(conversationPanels);
	const auth = getAuth();
	const transcriptNavigation = new TranscriptNavigationController({
		workspace,
		panels: conversationPanels,
		hasChat: (chatId) => !!sessions.byId[chatId],
		authority: () => auth.token,
	});
	const ticketSourceNavigation = new TicketSourceNavigationController({
		navigation: transcriptNavigation,
		notifications: getNotifications(),
	});
	setTicketSourceNavigation(ticketSourceNavigation);
	const sidebarSearch = getSidebarSearch();
	const searchNavigation = new SearchResultNavigationController({
		navigation: transcriptNavigation,
		notifications: getNotifications(),
		discardStaleResult: (target) => sidebarSearch.transcript.discardStaleTranscriptResult(target),
	});
	$effect(() =>
		onRegisterSearchNavigation?.({
			open: (selection) =>
				searchNavigation.open(selection, isMobile ? 'mobile' : workspace.currentWindowId),
			cancel: () => transcriptNavigation.invalidate(),
		}),
	);
	$effect(() => {
		void auth.token;
		void workspace.focusOwnerRevision;
		void sessions.byId;
		untrack(() => transcriptNavigation.reconcile());
	});
	const unregisterChatSurfaceTransfers =
		workspace.registerChatSurfaceTransferPort(conversationPanels);
	const openUserMessageNavigator = $derived(
		conversationCommands.current?.openUserMessageNavigator ?? null,
	);
	const conversationPanelActions = $derived(conversationCommands.current?.panelActions ?? null);
	let renamingTerminalId = $state<string | null>(null);
	let composerInsetPx = $state(0);
	let composerNotice = $state.raw<ComposerAvailabilityNoticePresentation | null>(null);
	const PORTABLE_SURFACE_STYLE = 'inset: 0;';

	const snapshot = $derived(workspace.layout.snapshot);
	const fullscreenWindowId = $derived(snapshot.fullscreenWindowId);
	const currentWindowId = $derived(workspace.currentWindowId);
	const projectedWindowId = $derived(fullscreenWindowId);
	const presentedCurrentWindowId = $derived(projectedWindowId ?? currentWindowId);
	const portablePresentations = $derived(visiblePortablePresentations(snapshot, isMobile));
	const visibleChatPlacements = $derived(
		visibleChatPresentations(snapshot, isMobile ? 'mobile' : 'desktop'),
	);
	const visibleChatAdmissions = $derived(
		visibleChatPlacements
			.map(({ chatId }) => {
				const chat = sessions.chatForPresentation(chatId);
				if (resolveChatSurfacePresentation(chat, sessions.isLoadingChats) !== 'conversation')
					return '-';
				return chat?.status === 'draft' ? 'd' : 'a';
			})
			.join(''),
	);
	const chatPresentations = $derived(
		visibleChatPlacements.flatMap((placement, index): ConversationPanelDescriptor[] => {
			const admission = visibleChatAdmissions[index];
			return admission === '-'
				? []
				: [{ ...placement, snapshotAdmission: admission === 'd' ? 'deferred' : 'admitted' }];
		}),
	);
	const scheduledPrompts = getScheduledPrompts();
	const needsSchedules = $derived(
		auth.isAuthenticated && chatPresentations.some((item) => item.snapshotAdmission === 'admitted'),
	);
	$effect(() => {
		if (needsSchedules) untrack(() => void scheduledPrompts.loadSummaryInBackground());
	});

	const fullscreenHiddenChats = $derived(
		fullscreenHiddenChatPresentations(snapshot, isMobile ? 'mobile' : 'desktop').filter(
			(item) =>
				resolveChatSurfacePresentation(
					sessions.chatForPresentation(item.chatId),
					sessions.isLoadingChats,
				) === 'conversation',
		),
	);

	const retainedSurfaceIds = $derived(retainedChatSurfaceIds(snapshot));
	const visibleGitProjects = $derived.by<GitQuickProjectLease[]>(() => {
		if (!composerStatusBarNeedsGit(localSettings)) return [];
		return chatPresentations.flatMap(({ chatId }) => {
			const chat = sessions.byId[chatId];
			if (!chat?.projectPath || !executors.gitAvailable(chat.executorId)) return [];
			const target = targetForChat(chat);
			const resolution = projectResolution.snapshotFor(target);
			return resolution.kind === 'available'
				? [
						{
							executorId: chat.executorId ?? 'local',
							executorContextKey: executors.gitContextKey(chat.executorId),
							projectPath: chat.projectPath,
							isProcessing: chat.isProcessing,
						},
					]
				: [];
		});
	});
	const visibleProjectTargetsKey = $derived.by(() =>
		visibleProjectTargets
			.map((target) => projectResolution.lifecycleKey(target))
			.sort()
			.join('\u0000'),
	);

	$effect(() => {
		if (!visibleProjectTargetsKey) return;
		const targets = untrack(() => visibleProjectTargets);
		const leases = untrack(() => targets.map((target) => projectResolution.retain(target)));
		return () => {
			for (const lease of leases) lease.release();
		};
	});

	$effect(() => {
		if (!composerStatusBarNeedsGit(localSettings) || !visibleProjectTargetsKey) return;
		const targets = untrack(() => visibleProjectTargets);
		const leases = untrack(() =>
			targets.map((target) => {
				const lease = projectResolution.retain(target);
				void lease.resolve();
				return lease;
			}),
		);
		return () => {
			for (const lease of leases) lease.release();
		};
	});

	const visibleProjectTargets = $derived.by(() => {
		return [
			...new Map(
				chatPresentations.flatMap(({ chatId }) => {
					const chat = sessions.byId[chatId];
					if (!chat?.projectPath) return [];
					const target = targetForChat(chat);
					return [[projectTargetKey(target), target] as const];
				}),
			).values(),
		];
	});

	function targetForChat(chat: {
		id: string;
		executorId?: string | null;
		status: string;
		projectPath: string;
	}): ProjectTarget {
		return chat.status === 'draft'
			? { kind: 'path', executorId: chat.executorId ?? 'local', projectPath: chat.projectPath }
			: {
					kind: 'chat',
					executorId: chat.executorId ?? 'local',
					chatId: chat.id,
					projectPath: chat.projectPath,
				};
	}
	const rootState = new WorkspaceRootState({
		get snapshot() {
			return snapshot;
		},
		get isMobile() {
			return isMobile;
		},
		get portablePresentations() {
			return portablePresentations;
		},
	});
	const renderedPresentations = $derived(
		renderedPortablePresentations(
			snapshot,
			isMobile,
			portablePresentations,
			rootState.retainedSingletonPresentationKeys,
		),
	);
	const renderedMobilePresentations = $derived(
		renderedPresentations.filter((item) => item.presentation === 'mobile'),
	);
	const geometry = $derived(
		computeWindowRects(snapshot.desktopRoot, (partitionId, ratio) =>
			rootState.partitionRatio(partitionId, ratio),
		),
	);
	const titlebarMetrics = $derived(
		workspaceWindowTitlebarMetrics(
			localSettings.workspaceWindowTitlebarHeightDeltaPx,
			uiZoomScale(localSettings.uiZoom),
			displayDensityScale(localSettings.displayDensity),
		),
	);
	const WINDOW_EDGE_EPSILON = 1e-6;
	const highlightedWindow = $derived.by(() => {
		if (
			!localSettings.highlightActiveWindow ||
			isMobile ||
			projectedWindowId ||
			geometry.windows.length <= 1
		) {
			return undefined;
		}
		return geometry.windows.find((entry) => entry.workspaceWindow.id === presentedCurrentWindowId);
	});

	function hasLeftSeparator(rect: WorkspaceWindowRect): boolean {
		return rect.left > WINDOW_EDGE_EPSILON;
	}

	function hasRightSeparator(rect: WorkspaceWindowRect): boolean {
		return rect.left + rect.width < 1 - WINDOW_EDGE_EPSILON;
	}

	const composerPlacement = $derived.by(
		(): {
			surface: ChatViewSurfaceDescriptor;
			windowId: WorkspaceWindowId | null;
			rect: WorkspaceWindowRect | null;
		} | null => {
			const anchorSurfaceId = workspace.composerAnchorSurfaceId;
			if (!anchorSurfaceId) return null;
			const surface = snapshot.surfaces[anchorSurfaceId];
			if (surface?.type !== 'chat') return null;
			if (isMobile) {
				return snapshot.mobileActiveSurfaceId === anchorSurfaceId
					? { surface, windowId: null, rect: null }
					: null;
			}
			const windowId = workspace.windowOf(anchorSurfaceId);
			if (!windowId || (projectedWindowId && projectedWindowId !== windowId)) return null;
			const workspaceWindow = windowNodeById(snapshot.desktopRoot, windowId);
			if (!workspaceWindow || workspaceWindow.tabs.activeId !== anchorSurfaceId) return null;
			const rect = geometry.windows.find(
				(entry) => entry.workspaceWindow.id === workspaceWindow.id,
			)?.rect;
			return rect
				? {
						surface,
						windowId: workspaceWindow.id,
						rect: displayRect(workspaceWindow.id, rect),
					}
				: null;
		},
	);
	const composerPanel = $derived(conversationPanels.composerPanel);
	const composerBound = $derived(
		Boolean(
			composerPlacement &&
			composerPanel?.surfaceId === composerPlacement.surface.id &&
			composerPanel?.chatId === composerPlacement.surface.chatId,
		),
	);
	const bridge = new ComposerSwitchBridge();
	$effect.pre(() => {
		const surface = composerPlacement?.surface ?? null;
		const surfaceChatId = surface?.chatId ?? null;
		bridge.update({
			surface: surface ? { id: surface.id, chatId: surface.chatId } : null,
			selectedChatId: sessions.selectedChatId,
			bound: composerBound,
			presentable:
				surfaceChatId !== null &&
				resolveChatSurfacePresentation(
					sessions.chatForPresentation(surfaceChatId),
					sessions.isLoadingChats,
				) === 'conversation',
		});
	});
	onDestroy(() => bridge.release());
	const composerLayerBound = $derived(composerBound || bridge.active);
	const liveLayerRectStyle = $derived(
		composerPlacement?.rect ? rectStyle(composerPlacement.rect) : 'inset: 0;',
	);
	const composerHasLeftSeparator = $derived(
		Boolean(composerPlacement?.rect && hasLeftSeparator(composerPlacement.rect)),
	);
	const composerHasRightSeparator = $derived(
		Boolean(composerPlacement?.rect && hasRightSeparator(composerPlacement.rect)),
	);
	const fallbackChatSurfaceId = $derived(
		Object.values(snapshot.surfaces).find(
			(surface): surface is ChatViewSurfaceDescriptor => surface.type === 'chat',
		)?.id ?? chatViewSurfaceId(CANONICAL_WINDOW_ID),
	);
	const terminalToRename = $derived(
		renamingTerminalId ? (terminals.sessions[renamingTerminalId]?.metadata ?? null) : null,
	);
	const mobileChatSurface = $derived.by(() => {
		if (!isMobile) return null;
		const surface = snapshot.surfaces[snapshot.mobileActiveSurfaceId];
		return surface?.type === 'chat' ? surface : null;
	});
	const mobileChat = $derived(
		mobileChatSurface?.chatId ? sessions.chatForPresentation(mobileChatSurface.chatId) : null,
	);
	const mobilePanel = $derived(
		mobileChatSurface ? conversationPanels.panel(mobileChatSurface.id) : null,
	);
	const mobilePanelRetainedOnDesktop = $derived(
		mobilePanel !== null && conversationPanels.retainedWindowId(mobilePanel.surfaceId) !== null,
	);
	const mobileChatPresentation = $derived(
		resolveChatSurfacePresentation(mobileChat, sessions.isLoadingChats),
	);
	const liveChatLayerVisible = $derived(
		composerLayerBound || Boolean(mobileChatSurface && mobileChatPresentation === 'empty'),
	);
	const mobileChatIsComposerAnchor = $derived(
		Boolean(
			mobileChatSurface?.chatId &&
			conversationPanels.isComposerTarget(mobileChatSurface.id, mobileChatSurface.chatId),
		),
	);

	$effect(() => {
		void snapshot;
		void isMobile;
		void portablePresentations;
		untrack(() => rootState.syncPresentationState());
	});

	$effect(() => {
		const activeChatIds = new Set(Object.keys(sessions.byId));
		if (sessions.selectedChatId) activeChatIds.add(sessions.selectedChatId);
		untrack(() => {
			conversationLifecycles.prune(activeChatIds);
			conversationTranscriptOverlays.prune(
				new Set([...activeChatIds, ...conversationLifecycles.pendingReplyChatIds()]),
			);
			asyncQuestions.prune(activeChatIds);
			conversationUi.pruneExecutionControls(activeChatIds);
		});
	});

	$effect.pre(() => {
		const enabled = localSettings.combineToolUseMessages;
		untrack(() => conversationPanels.setCombineMessages(enabled));
	});

	$effect.pre(() => {
		const visible = chatPresentations;
		untrack(() => conversationPanels.prepareForReconcile(visible));
	});

	$effect(() => {
		const visible = chatPresentations;
		const hidden = fullscreenHiddenChats;
		const surfaceIdsToRetain = retainedSurfaceIds;
		untrack(() => {
			conversationPanels.reconcile(visible, hidden);
			conversationPanels.pruneRemovedSurfaces(surfaceIdsToRetain);
		});
	});

	$effect(() => {
		const projects = visibleGitProjects;
		void gitQuickSummary.isEnabled;
		untrack(() => {
			gitQuickSummary.setVisibleProjects(projects);
			gitQuickSummary.reconcilePolling();
		});
	});

	onDestroy(() => {
		transcriptNavigation.invalidate();
		gitQuickSummary.setVisibleProjects([]);
		gitQuickSummary.reconcilePolling();
		unregisterChatSurfaceTransfers();
		conversationPanels.destroy();
		conversationLifecycles.destroy();
		rootState.destroy();
	});

	const surfaceCatalog = createWorkspaceSurfaceCatalog((chat) =>
		chatActions.requestProjectPath(chat),
	);

	function rectStyle(rect: WorkspaceWindowRect): string {
		return `left: ${rect.left * 100}%; top: ${rect.top * 100}%; width: ${rect.width * 100}%; height: ${rect.height * 100}%;`;
	}

	function displayRect(
		windowId: WorkspaceWindowId,
		rect: WorkspaceWindowRect,
	): WorkspaceWindowRect {
		return projectedWindowId === windowId ? { left: 0, top: 0, width: 1, height: 1 } : rect;
	}

	function resizerStyle(partition: WorkspacePartitionNode, bounds: WorkspaceWindowRect): string {
		const ratio = rootState.partitionRatio(partition.id, partition.ratio);
		if (partition.direction === 'horizontal') {
			const left = (bounds.left + bounds.width * ratio) * 100;
			return `left: calc(${left}% - 2px); top: ${bounds.top * 100}%; height: ${bounds.height * 100}%; width: 5px;`;
		}
		const top = (bounds.top + bounds.height * ratio) * 100;
		return `top: calc(${top}% - 2px); left: ${bounds.left * 100}%; width: ${bounds.width * 100}%; height: 5px;`;
	}

	function appendToChatDraft(block: string): ChatDraftAppendResult {
		return conversationCommands.current?.appendToDraft(block) ?? 'unavailable';
	}
</script>

{#snippet surfaceMenuItems(surfaceId: string, menu: MenuPrimitives)}
	{@const surface = snapshot.surfaces[surfaceId]}
	{@const chat = surface?.type === 'chat' && surface.chatId ? sessions.byId[surface.chatId] : null}
	{@const panel = surface?.type === 'chat' ? conversationPanels.panel(surface.id) : null}
	{#if chat}
		{@const chatCatalog = modelCatalog.forExecutor(chat.executorId)}
		{@const supportsFork = chatCatalog.supportsFork(chat.agentId)}
		<CurrentChatMenuItems
			{menu}
			selectedChat={chat}
			canReload={chat.canReloadFromNativeHistory ?? false}
			canUpdateProjectPath={executors.isReady(chat.executorId) &&
				chatCatalog.supportsUpdateProjectPath(chat.agentId)}
			canFork={supportsFork}
			canForkNow={canUseForkAction({
				supportsFork,
				supportsForkWhileRunning: chatCatalog.supportsForkWhileRunning(chat.agentId),
				isProcessing: chat.isProcessing,
			})}
			onOpenUserMessageNavigator={sessions.selectedChatId === chat.id
				? (openUserMessageNavigator ?? undefined)
				: undefined}
			onRename={() => chatActions.requestRename(chat)}
			onDetails={() => chatActions.requestDetails(chat)}
			onFreshSession={conversationPanelActions?.freshSessionAction?.(chat.id)}
			onReload={() => chatActions.reload(chat)}
			onShare={() => chatActions.requestShare(chat)}
			onConfigurePreambles={panel?.transcript.transcriptViewId
				? () => chatActions.configurePreambles(chat, panel.transcript.transcriptViewId)
				: undefined}
			onProjectPath={() => chatActions.requestProjectPath(chat)}
			onSetParent={() => chatActions.requestParent(chat)}
			isArchiveMutationPending={sessions.isArchiveMutationPending(chat.id)}
			onToggleArchive={() => chatActions.toggleArchive(chat)}
			onFork={() => chatActions.fork(chat)}
			onDelete={() => chatActions.requestDelete(chat)}
		/>
	{:else if surface?.type === 'terminal'}
		<TerminalWindowMenuItems
			{menu}
			terminalId={surface.terminalId}
			onRename={() => (renamingTerminalId = surface.terminalId)}
		/>
	{/if}
{/snippet}

{#snippet portableSurface(
	surfaceId: string,
	presentation: WorkspaceWindowId | 'mobile',
	visible: boolean,
)}
	{@const surface = snapshot.surfaces[surfaceId]}
	{#if surface && surface.type !== 'chat'}
		{#key `${presentation}:${surface.id}`}
			<PortableSurfaceFrame
				{surface}
				{presentation}
				{visible}
				style={PORTABLE_SURFACE_STYLE}
				onAppendToChatDraft={appendToChatDraft}
				onChooseProjectFolder={surfaceCatalog.onChooseProjectFolder}
				frameBridge={rootState.frameBridge(surface.id)}
			/>
		{/key}
	{/if}
{/snippet}

<div
	class="workspace-host-region relative flex h-full min-h-0 min-w-0 flex-1 bg-background"
	role="region"
	aria-label={m.workspace_workspace_region()}
	tabindex="-1"
	{@attach hostGeometry.attach}
>
	<div
		class="relative min-h-0 min-w-0 flex-1"
		class:hidden={isMobile}
		inert={isMobile}
		aria-hidden={isMobile}
	>
		{#each geometry.windows as { workspaceWindow, rect } (workspaceWindow.id)}
			{@const renderedRect = displayRect(workspaceWindow.id, rect)}
			<WorkspaceWindow
				{workspaceWindow}
				isCurrent={presentedCurrentWindowId === workspaceWindow.id}
				isVisible={!isMobile && (!projectedWindowId || projectedWindowId === workspaceWindow.id)}
				retainFullscreenChats={!isMobile && snapshot.fullscreenWindowId !== null}
				hasLeftSeparator={hasLeftSeparator(renderedRect)}
				hasRightSeparator={hasRightSeparator(renderedRect)}
				presentations={renderedPresentations}
				style={rectStyle(renderedRect)}
				labelFor={surfaceCatalog.label}
				panelActions={conversationPanelActions}
				{composerInsetPx}
				composerNotice={composerBound ? composerNotice : null}
				{titlebarMetrics}
				{surfaceMenuItems}
				frameBridge={(surfaceId) => rootState.frameBridge(surfaceId)}
				surfaceStyle={PORTABLE_SURFACE_STYLE}
				onAppendToChatDraft={appendToChatDraft}
				onChooseProjectFolder={surfaceCatalog.onChooseProjectFolder}
			/>
		{/each}
		{#if !projectedWindowId}
			{#each geometry.partitions as { partition, bounds } (partition.id)}
				{@const ratioBounds = workspace.resolvePartitionRatioBounds(partition.id) ?? {
					min: partition.ratio,
					max: partition.ratio,
					adjustable: false,
				}}
				<WorkspaceWindowResizer
					direction={partition.direction}
					ratio={rootState.partitionRatio(partition.id, partition.ratio)}
					style={resizerStyle(partition, bounds)}
					boundsFraction={partition.direction === 'horizontal' ? bounds.width : bounds.height}
					minRatio={ratioBounds.min}
					maxRatio={ratioBounds.max}
					titlebarHeightPx={titlebarMetrics.heightPx}
					disabled={!ratioBounds.adjustable}
					onPreview={(next) => rootState.setPartitionRatioPreview(partition.id, next)}
					onCommit={(next) => void workspace.setPartitionRatio(partition.id, next)}
				/>
			{/each}
		{/if}
	</div>

	{#if isMobile && mobileChatSurface}
		<div class="absolute inset-0 overflow-hidden bg-background">
			{#if mobileChat && mobilePanel && !mobilePanelRetainedOnDesktop}
				{#key mobilePanel}
					{const panel = mobilePanel}
					{const surfaceId = mobileChatSurface.id}
					{const initialChat = mobileChat}
					{const chat = $derived(mobileChat?.id === panel.chatId ? mobileChat : initialChat)}
					<ConversationPanel
						{surfaceId}
						{chat}
						{panel}
						isCommandOwner={workspace.focusOwner.kind !== 'chat-list' &&
							workspace.focusOwner.surfaceId === surfaceId}
						ownsComposer={composerBound && panel === composerPanel}
						isVisible={true}
						actions={conversationPanelActions}
						composerInsetPx={composerBound ? composerInsetPx : 0}
						composerNotice={composerBound ? composerNotice : null}
						reserveMobileToolbar={true}
					/>
				{/key}
			{:else if mobileChatPresentation === 'loading' || mobilePanel}
				<ChatLoadingState announcementsEnabled={mobileChatIsComposerAnchor} />
			{:else}
				<ChatEmptyState />
			{/if}
		</div>
	{/if}

	<WorkspaceConversationHost
		surfaceId={composerPlacement?.surface.id}
		fallbackSurfaceId={fallbackChatSurfaceId}
		host={composerBound && composerPlacement ? (composerPlacement.windowId ?? 'mobile') : null}
		visible={liveChatLayerVisible}
		style={liveLayerRectStyle}
		topPx={composerPlacement && !isMobile ? titlebarMetrics.heightPx : undefined}
		leftSeparator={composerHasLeftSeparator}
		rightSeparator={composerHasRightSeparator}
	>
		<ChatSurface
			{isMobile}
			isVisible={composerLayerBound}
			isInteractive={liveChatLayerVisible && workspace.isChatInteractive}
			onComposerHeightChange={(height) => (composerInsetPx = height)}
			onComposerNoticeChange={(notice) => (composerNotice = notice)}
			{chatActions}
			transcriptCache={chatTranscriptCache}
		/>
	</WorkspaceConversationHost>

	{#if isMobile}
		{#each renderedMobilePresentations as item (`${item.presentation}:${item.surfaceId}`)}
			{@render portableSurface(item.surfaceId, item.presentation, item.visible)}
		{/each}
	{/if}
	{#if highlightedWindow}
		{@const rect = highlightedWindow.rect}
		<div
			data-workspace-window-active-border={highlightedWindow.workspaceWindow.id}
			aria-hidden="true"
			class="pointer-events-none absolute z-40 border border-workspace-window-active-border"
			style:left={`${rect.left * 100}%`}
			style:top={`${rect.top * 100}%`}
			style:width={`calc(${rect.width * 100}% + ${hasRightSeparator(rect) ? 1 : 0}px)`}
			style:height={`calc(${rect.height * 100}% + ${rect.top + rect.height < 1 - WINDOW_EDGE_EPSILON ? 1 : 0}px)`}
		></div>
	{/if}
</div>

<FileDialogHost onAppendToChatDraft={appendToChatDraft} />

{#if gitBranchActions.showNewBranchModal}
	<NewBranchModal
		contextKey={JSON.stringify([
			gitBranchActions.executorId,
			gitBranchActions.newBranchEffectiveProjectKey,
			gitBranchActions.newBranchSurfaceId,
		])}
		currentBranch={gitBranchActions.newBranchCurrentBranch || 'HEAD'}
		newBranchName={gitBranchActions.newBranchName}
		refOptions={gitBranchActions.newBranchRefs}
		selectedBaseRef={gitBranchActions.newBranchBaseRef}
		isLoadingRefs={gitBranchActions.isLoadingNewBranchRefs}
		isCreatingBranch={gitBranchActions.isCreatingBranch}
		onNameChange={(name) => (gitBranchActions.newBranchName = name)}
		onBaseRefChange={(ref) => (gitBranchActions.newBranchBaseRef = ref)}
		onSearchRefs={(query) => void gitBranchActions.searchNewBranchRefs(query)}
		onCreateBranch={() => void gitBranchActions.createBranch()}
		onClose={() => gitBranchActions.closeNewBranchDialog()}
	/>
{/if}

<TerminalRenameDialog
	terminal={terminalToRename}
	hostLabel={terminalToRename
		? terminals.executorLabel(terminals.executorIdFor(terminalToRename.terminalId))
		: 'Local'}
	onClose={() => (renamingTerminalId = null)}
	onRename={(terminalId, title) => terminals.rename(terminalId, title)}
/>
