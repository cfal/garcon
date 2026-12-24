<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { getAsyncQuestionController, setAsyncQuestionPanel } from '$lib/chat/conversation/async-question-context.js';
	import { panelSubagents, revealPanelSubagentTool } from '$lib/chat/transcript/panel-subagents.js';
	import type { SubagentManagementEntry } from '$lib/chat/transcript/subagent-management.js';
	import { agentCounts } from './agent-picker';
	import { owningWorkflowRun } from './owning-workflow-run.js';
	import ScheduledTasksButton from './ScheduledTasksButton.svelte';
	import AgentsButton from './AgentsButton.svelte';
	import ConversationFeed from './transcript/ConversationFeed.svelte';
	import { ConversationFeedItemState } from './transcript/ConversationFeedItemState.svelte.js';
	import ConversationPanelScrollControls from './ConversationPanelScrollControls.svelte';
	import { composerLoadingStatus } from '$lib/chat/conversation/composer-loading-status.js';
	import ComposerStatusBar from './composer/ComposerStatusBar.svelte';
	import ComposerAvailabilityNotice from './composer/ComposerAvailabilityNotice.svelte';
	import ComposerQuestionDock from './composer/ComposerQuestionDock.svelte';
	import { composerQuestion, composerQuestionKey } from '$lib/chat/composer/composer-question.js';
	import { setComposerQuestionPresentation } from '$lib/chat/composer/composer-question-context.js';
	import { asyncQuestionDraftKey } from '$lib/chat/conversation/async-question-controller.svelte.js';
	import type { ComposerAvailabilityNoticePresentation } from '$lib/chat/composer/composer-availability.js';
	import MessageRenderFallback from './transcript/MessageRenderFallback.svelte';
	import QueueControls from './queue/QueueControls.svelte';
	import { agentOwnerLabel } from '$lib/chat/conversation/effective-agent-owner.js';
	import type { QueueEntryOwner } from '$shared/queue-state';
	import type { ConversationPanelActions } from './conversation-panel-actions.js';
	import type { ConversationPanelRegistration } from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
	import type { ConversationFeedPresentationPort } from '$lib/chat/transcript/conversation-feed-presentation-port.js';
	import type { ConversationPanelRestoreTarget } from '$lib/chat/transcript/conversation-panel-restore-target.js';
	import type { ConversationViewportPort } from '$lib/chat/transcript/conversation-viewport-port.js';
	import { observeConversationViewportScrollGestures } from '$lib/chat/transcript/conversation-scroll-gesture.js';
	import { registerManagedWorkspaceScrollRegion } from '$lib/workspace/workspace-scroll-region.js';
	import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types.js';
	import type { ChatViewSurfaceId } from '$lib/workspace/surface-types.js';
	import {
		getAppShell,
		getChatSessions,
		getScheduledPrompts,
		getConversationUi,
		getGitBranchActions,
		getGitQuickSummary,
		getExecutors,
		getLocalSettings,
		getModelCatalog,
	} from '$lib/context';
	import {
		CHAT_DOCK_SHELL_BASE_CLASS,
		CHAT_MAX_WIDTH_DOCK_SHELL_CLASS,
		chatDockFrameClass,
	} from '$lib/chat/conversation/chat-max-width.js';
	import type { ComposerStatusBarBranchControls } from './composer/composer-status-bar-types.js';
	import { composerStatusBarPresentation } from '$lib/chat/composer/composer-status-bar.js';
	import { cn } from '$lib/utils/cn';

	interface Props {
		surfaceId: ChatViewSurfaceId;
		chat: ChatSessionRecord;
		panel: ConversationPanelRegistration;
		isCommandOwner: boolean;
		ownsComposer: boolean;
		isVisible?: boolean;
		actions: ConversationPanelActions | null;
		composerInsetPx?: number;
		composerNotice?: ComposerAvailabilityNoticePresentation | null;
		reserveMobileToolbar?: boolean;
	}

	let {
		surfaceId,
		chat,
		panel,
		isCommandOwner,
		ownsComposer,
		isVisible = true,
		actions,
		composerInsetPx = 0,
		composerNotice = null,
		reserveMobileToolbar = false,
	}: Props = $props();

	const itemState = new ConversationFeedItemState();
	const sessions = getChatSessions();
	const chatId = $derived(chat.id);
	const authoritativeChat = $derived(sessions.byId[chatId]);
	const scheduledPrompts = getScheduledPrompts();
	const conversationUi = getConversationUi();
	const localSettings = getLocalSettings();
	const rootModelCatalog = getModelCatalog();
	const modelCatalog = $derived(
		rootModelCatalog.forExecutor(authoritativeChat ? authoritativeChat.executorId : null),
	);
	const conversationActions = $derived.by(() => {
		if (!authoritativeChat) return false;
		const agent = modelCatalog.getAgent(authoritativeChat.agentId);
		return Boolean(agent && agent.executionPolicy !== 'literal');
	});
	function authoritativeMutation<Args extends unknown[], Result>(
		mutation: (...args: Args) => Result,
	): (...args: Args) => Result | undefined {
		return (...args) => authoritativeChat ? mutation(...args) : undefined;
	}
	const forkChat = authoritativeMutation((ordinal?: number) => actions?.fork(surfaceId, chatId, ordinal));
	const clearBefore = authoritativeMutation((ordinal: number) => actions?.clearBefore(surfaceId, chatId, ordinal));
	const appendToDraft = authoritativeMutation((block: string) => actions?.appendToDraft(surfaceId, chatId, block));
	const generateTitleFromMessage = authoritativeMutation((message: string, ordinal?: number) =>
		actions?.generateTitle(surfaceId, chatId, message, ordinal) ?? Promise.resolve());
	const appShell = getAppShell();
	const quickGit = getGitQuickSummary();
	const quickGitBranches = getGitBranchActions();
	const executors = getExecutors();
	function queuedOwnerLabel(owner: QueueEntryOwner): string {
		return agentOwnerLabel(owner, chat, {
			catalogs: rootModelCatalog,
			executors,
		});
	}
	const asyncQuestions = getAsyncQuestionController();
	const questionTarget = $derived({
		chatId,
		transcriptViewId: panel.transcript.transcriptViewId,
		expectedAgentId: authoritativeChat?.agentId ?? '',
		expectedAgentOwnershipEpoch: authoritativeChat?.agentOwnershipEpoch ?? '',
	});
	const lastOwnershipBoundary = $derived(
		panel.transcript.rowIndex.lastOwnershipBoundary,
	);
	const recordedQuestionAnswers = $derived.by(() => {
		const answers = new Map<string, string>();
		for (const message of panel.transcript.rowIndex.questionAnswers) {
			const reply = message.metadata?.questionReply;
			const source = reply?.source;
			if (!reply || !source || source.chatId !== chat.id) continue;
			if (source.transcriptViewId !== panel.transcript.transcriptViewId) continue;
			answers.set(JSON.stringify([source.ordinal, reply.questionId]), reply.answer);
		}
		return answers;
	});
	function canReplyToQuestion(ordinal: number): boolean {
		return Boolean(authoritativeChat?.agentOwnershipEpoch && panel.transcript.transcriptViewId
			&& !panel.transcript.hasLaterMessages && ordinal > lastOwnershipBoundary);
	}
	const asyncQuestionPanel = setAsyncQuestionPanel({
		controller: asyncQuestions,
		get identity() { return questionTarget; },
		get excludedResendOrdinals() { return panel.transcript.excludedResendOrdinals; },
		canReply: canReplyToQuestion,
		canSubmit: (ordinal) => isVisible && canReplyToQuestion(ordinal)
			&& authoritativeChat !== undefined
			&& executors.isReady(authoritativeChat.executorId ?? 'local') && modelCatalog.isValidated
			&& !actions?.isDirectAdmissionPending(chatId),
		recordedAnswer: (ordinal, questionId) => recordedQuestionAnswers.get(JSON.stringify([ordinal, questionId])),
	});
	$effect(() => {
		const { chatId, transcriptViewId } = questionTarget;
		if (transcriptViewId) untrack(() => asyncQuestions.retainView(chatId, transcriptViewId));
	});

	const chatContext = $derived({
		chatId,
		executorId: authoritativeChat
			? (authoritativeChat.executorId ?? 'local')
			: (chat.executorId ?? 'local'),
		projectPath: authoritativeChat ? authoritativeChat.projectPath : chat.projectPath,
		executorBindingAuthoritative: Boolean(authoritativeChat),
	});
	const taskCounts = $derived(scheduledPrompts.countsByChatId.get(chatId));
	const showTasks = $derived(localSettings.composerStatusBarAlwaysShowScheduledTasks || !!taskCounts);
	const availabilityNotice = $derived(
		ownsComposer && composerNotice?.chatId === chatId ? composerNotice : null,
	);
	const queue = $derived(conversationUi.getExecutionControl(chatId)?.queue ?? null);
	const pendingPermissions = $derived(conversationUi.pendingPermissionsFor(chatId));
	const loadingStatus = $derived(composerLoadingStatus(chatId, panel.lifecycle, pendingPermissions));
	const scriptPolicyTarget = $derived(
		isVisible && authoritativeChat?.status === 'running' && authoritativeChat.agentOwnershipEpoch &&
		panel.transcript.transcriptViewId
			? { chatId, transcriptViewId: panel.transcript.transcriptViewId, agentOwnershipEpoch: authoritativeChat.agentOwnershipEpoch }
			: undefined,
	);
	const isProcessing = $derived(sessions.isChatProcessing(chatId));
	const currentPanel = $derived(
		isVisible && panel.surfaceId === surfaceId && panel.chatId === chatId &&
			panel.transcript.activeChatId === chatId ? panel : null,
	);
	const nativeEntries = $derived(currentPanel ? panelSubagents(currentPanel.transcript, isProcessing) : []);
	const subagents: SubagentManagementEntry[] = $derived(
		nativeEntries.length > 0 && localSettings.hiddenToolTypes.includes('codex-subagent-tool-use')
			? nativeEntries.map(({ anchorId: _anchorId, ...entry }) => entry)
			: nativeEntries,
	);
	const counts = $derived(agentCounts(sessions.childrenByParent.get(chatId) ?? [], subagents));
	const owningRunId = $derived(
		authoritativeChat
			? (owningWorkflowRun(sessions.workflowRuns, chatId)?.runId ?? null)
			: null,
	);
	const enabledCount = $derived(taskCounts?.enabled ?? 0);
	const onJumpToTool = $derived.by(() => {
		const source = panel;
		const viewId = source.transcript.transcriptViewId;
		function canJump(anchorId: string) {
			return source === currentPanel && source.isPresentationVisible &&
				Boolean(viewId) && source.transcript.transcriptViewId === viewId &&
				subagents.some((entry) => entry.anchorId === anchorId);
		}
		return async (anchorId: string) => {
			if (!canJump(anchorId)) return;
			if (revealPanelSubagentTool(source.transcript, anchorId)) {
				await tick();
				if (!canJump(anchorId)) return;
			}
			void source.scroll.jumpToDomAnchor(anchorId);
		};
	});
	const canInterrupt = $derived(
		isProcessing && panel.lifecycle.loadingStatus?.can_interrupt !== false,
	);
	const canSteer = $derived(
		authoritativeChat !== undefined && isProcessing &&
		modelCatalog.supportsSteering(authoritativeChat.agentId),
	);
	const executorId = $derived(
		authoritativeChat ? (authoritativeChat.executorId ?? 'local') : null,
	);
	const projectPath = $derived(authoritativeChat?.projectPath || null);
	const presentationProjectPath = $derived(
		authoritativeChat ? authoritativeChat.projectPath : chat.projectPath,
	);
	const gitProject = $derived(executorId && projectPath ? { executorId, projectPath } : null);
	const quickGitSummary = $derived(quickGit.summaryFor(gitProject));
	const quickGitBranchError = $derived(
		projectPath &&
			quickGitBranches.executorId === executorId &&
			quickGitBranches.currentProjectPath === projectPath
			? quickGitBranches.lastError
			: null,
	);
	const quickGitError = $derived(quickGit.lastErrorFor(gitProject) ?? quickGitBranchError);
	const quickGitRefreshing = $derived(quickGit.isRefreshingFor(gitProject));
	const statusBar = $derived(
		composerStatusBarPresentation(localSettings, {
			projectPath: presentationProjectPath || null,
			classification: quickGit.classificationFor(gitProject),
			gitAvailable: executorId !== null && executors.gitAvailable(executorId),
		}),
	);
	const canUpdateProjectPath = $derived(
		authoritativeChat !== undefined &&
			executorId !== null &&
			!isProcessing &&
			executors.isReady(executorId) &&
			(authoritativeChat.status === 'draft' || modelCatalog.supportsUpdateProjectPath(authoritativeChat.agentId)),
	);
	const queueVisible = $derived((queue?.entries.length ?? 0) > 0);
	let dismissedQuestionKey = $state('');
	const activeQuestion = $derived(
		composerQuestion(panel.transcript.entries, pendingPermissions, {
			chatId,
			transcriptViewId: panel.transcript.transcriptViewId,
			isProcessing,
			hasLaterMessages: panel.transcript.hasLaterMessages,
		}),
	);
	const questionKey = $derived(
		activeQuestion
			? composerQuestionKey(activeQuestion, chatId, panel.transcript.transcriptViewId)
			: '',
	);
	const choiceDeliveryStatus = $derived(
		activeQuestion?.kind === 'plain' ? actions?.choiceStatus(questionKey) : undefined,
	);
	const questionVisible = $derived.by(() => {
		if (
			!ownsComposer ||
			!isVisible ||
			!activeQuestion ||
			dismissedQuestionKey === questionKey ||
			choiceDeliveryStatus === 'sent'
		)
			return false;
		if (activeQuestion.kind !== 'async') return true;
		return (
			canReplyToQuestion(activeQuestion.ordinal) &&
			(activeQuestion.message.questions?.questions.some((prompt) => {
				const draft = asyncQuestions.get(
					asyncQuestionDraftKey(questionTarget, activeQuestion.ordinal, prompt.id),
				);
				return (
					!draft?.dismissed &&
					draft?.status !== 'sent' &&
					!recordedQuestionAnswers.has(JSON.stringify([activeQuestion.ordinal, prompt.id]))
				);
			}) ??
				false)
		);
	});
	const answerEnabled = $derived(
		Boolean(
			actions &&
			isCommandOwner &&
			isVisible &&
			authoritativeChat !== undefined &&
			executors.isReady(executorId) &&
			modelCatalog.isValidated &&
			!actions?.isDirectAdmissionPending(chatId),
		),
	);
	setComposerQuestionPresentation({
		get question() { return questionVisible ? activeQuestion : null; },
	});
	const inputDockVisible = $derived(queueVisible || questionVisible);
	const dockShellClass = $derived(
		cn(CHAT_DOCK_SHELL_BASE_CLASS, CHAT_MAX_WIDTH_DOCK_SHELL_CLASS[localSettings.chatMaxWidth]),
	);
	const queueShellClass = $derived.by(() => {
		if (!inputDockVisible) return '';
		return cn(
			'flex min-h-0 flex-col',
			CHAT_MAX_WIDTH_DOCK_SHELL_CLASS[localSettings.chatMaxWidth],
			'pb-2',
		);
	});
	const dockFrameClass = $derived(chatDockFrameClass(localSettings.chatMaxWidth));
	const surfaceIdentity = $derived(`${surfaceId}:${panel.transcript.transcriptViewId}`);
	const isPreparingInitialScroll = $derived(
		panel.scroll.isPreparingInitialScroll && localSettings.autoScrollToBottom,
	);
	const announcementsEnabled = $derived(ownsComposer && isVisible);
	const branchSelector = $derived.by<ComposerStatusBarBranchControls | null>(() => {
		if (!statusBar.gitBranch || !projectPath || !quickGitSummary) return null;
		const exposesCurrentBranchState =
			isCommandOwner &&
			quickGitBranches.executorId === executorId &&
			quickGitBranches.currentProjectPath === projectPath;
		return {
			refs: exposesCurrentBranchState ? quickGitBranches.refs : [],
			sort: quickGitBranches.branchSort,
			isOpen: exposesCurrentBranchState && quickGitBranches.showBranchDropdown,
			isLoading: exposesCurrentBranchState && quickGitBranches.isLoadingBranches,
			onToggle: () => void actions?.toggleBranch(surfaceId, chatId),
			onClose: () => actions?.closeBranch(surfaceId, chatId),
			onCreateBranch: () => actions?.createBranch(surfaceId, chatId),
			onSwitchBranch: (branch) => actions?.switchBranch(surfaceId, chatId, branch),
			onSearchRefs: (query) => actions?.searchBranches(surfaceId, chatId, query),
			onSortRefs: (key, query) => actions?.sortBranches(surfaceId, chatId, key, query),
			onSwitchDialogClose: () => actions?.closeSwitchBranchDialog(surfaceId, chatId),
		};
	});

	let scrollContainer = $state<HTMLDivElement | null>(null);
	let conversationViewport = $state<ConversationViewportPort | null>(null);
	let queueControlsContainer = $state<HTMLDivElement>();
	let tasksButton = $state<ScheduledTasksButton>();
	let agentsButton = $state<AgentsButton>();
	let tray = $state<ComposerStatusBar>();
	let queuePresentation = $state<{ prepareForHide(): void }>();
	let feedPresentation = $state<ConversationFeedPresentationPort | null>(null);
	let detachedRestoreTarget: ConversationPanelRestoreTarget | null = null;

	function closeTrayPopovers() {
		tray?.close();
		agentsButton?.close();
		tasksButton?.close();
	}

	function openOwningWorkflowRun(): void {
		const runId = owningRunId;
		if (!runId || !authoritativeChat) return;
		actions?.openOwningRun?.(surfaceId, chatId, runId);
	}

	function setFeedPresentation(port: ConversationFeedPresentationPort | null): void {
		if (port) {
			feedPresentation = port;
			detachedRestoreTarget = null;
			return;
		}
		detachedRestoreTarget = feedPresentation?.captureRestoreTarget() ?? detachedRestoreTarget;
		feedPresentation = null;
	}

	$effect(() => {
		const registration = panel;
		return untrack(() =>
			registration.attachPresentation({
				getScrollContainer: () => scrollContainer,
				getViewport: () => conversationViewport,
				getQueueContainer: () => queueControlsContainer,
				captureRestoreTarget: () =>
					feedPresentation?.captureRestoreTarget() ?? detachedRestoreTarget,
				closeTransients: () => {
					closeTrayPopovers();
					feedPresentation?.closeTransients();
				},
				prepareForHide: () => {
					closeTrayPopovers();
					feedPresentation?.prepareForHide();
					queuePresentation?.prepareForHide();
				},
			}),
		);
	});

	$effect(() => {
		if (!isVisible) return;
		const viewport = conversationViewport;
		if (viewport) panel.resumePendingRestore();
	});

	$effect(() => {
		panel.scroll.setViewportVisible(isVisible);
	});

	$effect.pre(() => {
		if (isCommandOwner) return;
		untrack(() => panel.prepareForInteractionLoss());
	});

	$effect(() => {
		if (!isVisible) return;
		void chatId;
		void panel.transcript.loadStatus;
		void panel.transcript.displayMessageCount;
		void panel.transcript.feedMutationClock.dataRevision;
		void conversationViewport;
		const autoScrollToBottom = localSettings.autoScrollToBottom;
		panel.scroll.reconcilePinnedProjection();
		panel.scroll.reconcileInitialBottomRestore(autoScrollToBottom);
	});

	$effect(() => {
		if (!isVisible) return;
		void panel.transcript.pagingRevision;
		void panel.transcript.feedMutationClock.dataRevision;
		void panel.transcript.isLoadingMessages;
		void conversationViewport;
		untrack(() => panel.scroll.wakeCoverage());
	});

	$effect(() => {
		const element = scrollContainer;
		const viewport = conversationViewport;
		if (!element || !isVisible) return;
		const stop = observeConversationViewportScrollGestures(element, (intent) => {
			if (intent.touch !== null) panel.scroll.noteNativeTouchLifecycle(intent.touch);
			if (intent.contact === 'end') {
				panel.scroll.finishDirectionlessUserScrollIntent();
			} else {
				panel.scroll.noteUserScrollIntent(
					intent.direction,
					intent.touch === null ? 'other' : 'native-touch',
				);
			}
		});
		return () => {
			stop();
			panel.scroll.finishDirectionlessUserScrollIntent();
			panel.scroll.cancelNativeScroll(viewport);
		};
	});

	$effect(() => {
		if (!isVisible) return;
		void queueControlsContainer;
		void scrollContainer;
		void chatId;
		return panel.scroll.observeQueueResize();
	});

	$effect(() => {
		if (!isVisible) return;
		void scrollContainer;
		void chatId;
		return panel.scroll.observeScrollContainerResize();
	});

	$effect(() => {
		const region = scrollContainer;
		if (!region || !isVisible) return;
		return registerManagedWorkspaceScrollRegion(region, 'primary', (_element, direction) =>
			panel.scroll.scrollFeedHalfPage(direction),
		);
	});
</script>

<div
	class="flex h-full min-h-0 flex-col bg-background"
	tabindex="-1"
	data-conversation-panel={surfaceId}
	data-conversation-panel-chat-id={chatId}
	data-conversation-panel-command-owner={isCommandOwner ? 'true' : undefined}
	data-conversation-panel-composer-anchor={ownsComposer ? 'true' : undefined}
>
	<div class="relative flex min-h-0 flex-1 flex-col">
		<svelte:boundary>
			<ConversationFeed
				{itemState}
				{chatContext}
				transcript={panel.transcript}
				agentId={authoritativeChat?.agentId ?? chat.agentId}
				bind:scrollContainer
				onscroll={() => panel.scroll.handleScroll()}
				onUserScrollIntent={(direction) => panel.scroll.noteUserScrollIntent(direction)}
				onLoadEarlier={() => void panel.scroll.requestPage('earlier', 'button')}
				onLoadLater={() => void panel.scroll.requestPage('later', 'button')}
				onPermissionDecision={(permissionOccurrenceId, decision) =>
					actions?.decidePermission(surfaceId, chatId, permissionOccurrenceId, decision)}
				onExitPlanMode={(permissionOccurrenceId, choice, plan) =>
					actions?.exitPlanMode(surfaceId, chatId, permissionOccurrenceId, choice, plan)}
				pendingPermissionRequests={pendingPermissions}
				{scriptPolicyTarget}
				onRetry={() => actions?.reload(surfaceId, chatId)}
				onForkChat={authoritativeChat ? forkChat : undefined}
				onClearBefore={authoritativeChat ? clearBefore : undefined}
				onAppendToDraft={conversationActions ? appendToDraft : undefined}
				onGenerateTitleFromMessage={authoritativeChat ? generateTitleFromMessage : undefined}
				{isPreparingInitialScroll}
				{isVisible}
				{announcementsEnabled}
				pinnedToBottom={panel.scroll.isPinnedToBottom}
				{surfaceIdentity}
				onViewportPortChange={(port) => (conversationViewport = port)}
				onPresentationPortChange={setFeedPresentation}
				onInitialEndRestored={() => panel.completeInitialBottomRestore()}
				onCoverageChange={() => panel.scroll.wakeCoverage()}
				{isProcessing}
			/>
			{#snippet failed(error)}
				<MessageRenderFallback {error} />
			{/snippet}
		</svelte:boundary>
		<ConversationPanelScrollControls {panel} {reserveMobileToolbar} />
	</div>

	<div bind:this={queueControlsContainer} class={queueShellClass}>
		<div class={cn(dockFrameClass, 'flex min-h-0 flex-col')}>
			{#if questionVisible && activeQuestion}
				<ComposerQuestionDock
					question={activeQuestion}
					identity={questionKey}
					asyncPanel={asyncQuestionPanel}
					permissionDraft={activeQuestion.kind === 'permission' ? itemState.permissionDraft(activeQuestion.request.permissionOccurrenceId) : undefined}
					onPermissionDraftChange={(draft) => {
						if (activeQuestion?.kind === 'permission') itemState.setPermissionDraft(activeQuestion.request.permissionOccurrenceId, draft);
					}}
					deliveryStatus={choiceDeliveryStatus}
					canAnswer={answerEnabled}
					onDecision={(permissionOccurrenceId, decision) =>
						actions?.decidePermission(surfaceId, chatId, permissionOccurrenceId, decision)}
					onSubmit={(answers) =>
						actions?.answerChoice(
							surfaceId,
							chatId,
							panel.transcript.transcriptViewId,
							questionKey,
							answers,
						) ?? Promise.resolve(false)}
					onDismiss={() => {
						dismissedQuestionKey = questionKey;
					}}
				/>
			{/if}
			<QueueControls
				bind:this={queuePresentation}
				{chatId}
				{queue}
				{isVisible}
				{canInterrupt}
				{canSteer}
				{announcementsEnabled}
				currentOwner={chat}
				ownerLabel={queuedOwnerLabel}
				onInterrupt={() => actions?.interruptQueue(surfaceId, chatId)}
				onSteer={(entry, revision) => actions?.steerQueue(surfaceId, chatId, entry, revision)}
				onPause={() => actions?.pauseQueue(surfaceId, chatId) ?? Promise.resolve()}
				onResume={(pauseId) =>
					actions?.resumeQueue(surfaceId, chatId, pauseId) ?? Promise.resolve()}
				onQueueControlError={(operationChatId, action, error) =>
					actions?.reportQueueControlError(surfaceId, operationChatId, action, error)}
				onEdit={(entry) => actions?.editQueue(surfaceId, chatId, entry)}
				onMove={(source, target, placement, revision) =>
					actions?.moveQueue(surfaceId, chatId, source, target, placement, revision) ??
					Promise.resolve()}
				onDelete={(entryId) =>
					actions?.deleteQueue(surfaceId, chatId, entryId) ?? Promise.resolve()}
			/>
		</div>
	</div>

	{#if availabilityNotice}
		<div
			class={dockShellClass}
			data-conversation-panel-notice
		>
			<div class={dockFrameClass}>
				<ComposerAvailabilityNotice {...availabilityNotice} />
			</div>
		</div>
	{/if}

	<ComposerStatusBar
		bind:this={tray}
		identity={surfaceId + ':' + chatId}
		taskCount={showTasks ? enabledCount : null}
		agentCounts={counts}
		owningRunId={owningRunId}
		onOwningRun={openOwningWorkflowRun}
		onAgents={() => agentsButton?.openPicker()}
		chatMaxWidth={localSettings.chatMaxWidth}
		processing={isProcessing
			? {
					isVisible,
					status: loadingStatus,
					spinnerSelectionKey: `${surfaceId}:${chatId}`,
					onAbort: () => void actions?.stop(surfaceId, chatId),
				}
			: undefined}
		{ownsComposer}
		items={statusBar}
		projectPath={presentationProjectPath}
		onProjectPath={canUpdateProjectPath && actions
			? () => actions?.chooseProjectFolder(surfaceId, chatId)
			: undefined}
		summary={quickGitSummary}
		isRefreshing={quickGitRefreshing}
		lastError={quickGitError}
		{branchSelector}
		isMobile={appShell.isMobile}
		reduceMotion={localSettings.reduceMotion}
		{announcementsEnabled}
		onCommit={() => actions?.openCommit(surfaceId, chatId)}
	>
		{#snippet scheduledTasks(compact)}
			{#if showTasks}
				<ScheduledTasksButton
					bind:this={tasksButton}
					{compact}
					{enabledCount}
					{chatId}
					totalCount={taskCounts?.total ?? 0}
					draft={chat.status === 'draft'}
					isMobile={appShell.isMobile}
				/>
			{/if}
		{/snippet}
		{#snippet agents(compact, folded, overflowAnchor)}
			<AgentsButton
				{counts}
				{compact}
				{folded}
				{overflowAnchor}
				bind:this={agentsButton}
				{subagents}
				{onJumpToTool}
				parentChatId={chatId}
				isMobile={appShell.isMobile}
				onSelect={(targetChatId) => actions?.selectDelegate(surfaceId, chatId, targetChatId)}
			/>
		{/snippet}
	</ComposerStatusBar>
	<div
		class="shrink-0"
		aria-hidden="true"
		data-conversation-panel-composer-spacer
		style:height={`${ownsComposer ? composerInsetPx : 0}px`}
	></div>
</div>
