<script lang="ts">
	import { isIosWebKit } from '$lib/layout/apple-touch-webkit.js';
	import { onDestroy, untrack } from 'svelte';
	import ScriptPolicyScope from '$lib/components/permissions/ScriptPolicyScope.svelte';
	import type { ScriptPolicySession, LiveScriptPolicyTarget } from '$lib/chat/conversation/script-policy-session.svelte.js';
	import type { ScriptActivityPhase } from '$shared/script-permissions';
	import {
		scriptActivityStateFor,
		scriptPolicyTargetMatchesCurrent,
	} from './script-command-status.js';
	import ScriptSessionGrants from '../ScriptSessionGrants.svelte';
	import ScriptApprovalRequest from './ScriptApprovalRequest.svelte';
	import ConversationFeedVirtualRow from './ConversationFeedVirtualRow.svelte';
	import type { PendingPermissionRequest } from '$lib/types/chat';
	import type { PermissionDecisionPayload } from '$shared/chat-command-contracts';
	import { getLocalSettings, getModelCatalog, getRemoteSettings } from '$lib/context';
	import type { ActiveTranscriptState } from '$lib/chat/transcript/active-transcript-state.svelte.js';
	import type { ConversationMessageChatContext } from '$lib/chat/transcript/conversation-message-context.js';
	import type { SessionAgentId } from '$lib/chat/sessions/chat-session-types';
	import type { ConversationFeedPresentationPort } from '$lib/chat/transcript/conversation-feed-presentation-port.js';
	import * as m from '$lib/paraglide/messages.js';
	import {
		CHAT_FEED_CONTENT_BASE_CLASS,
		CHAT_MAX_WIDTH_FEED_CONTENT_CLASS,
		CHAT_MAX_WIDTH_FEED_VIEWPORT_CLASS,
	} from '$lib/chat/conversation/chat-max-width.js';
	import { delayedLoading } from '../delayed-loading.svelte.js';
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import { Button } from '$lib/components/ui/button';
	import { Scrollbar } from '$lib/components/ui/scroll-area';
	import { cn } from '$lib/utils/cn';
	import { ScrollArea as ScrollAreaPrimitive } from 'bits-ui';
	import {
		canShowForkAtMessageAction,
		canUseForkAtMessageAction,
	} from '$lib/chat/actions/fork-at-message-action.js';
	import { visiblePendingPermissionRequests } from '$lib/chat/transcript/conversation-feed-items.js';
	import { createHiddenBashCommandMatcherCache } from '$lib/chat/transcript/hidden-bash-commands.js';
	import {
		conversationScrollbarScrollDirection,
		conversationScrollbarTrackDirection,
		conversationWheelScrollDirection,
	} from '$lib/chat/transcript/conversation-scroll-gesture.js';
	import {
		ConversationFeedProjectionState,
		type ConversationFeedProjectionInput,
	} from './conversation-feed-projection-state.svelte.js';
	import { ConversationFeedRetentionState } from './conversation-feed-retention-state.svelte.js';
	import { ConversationFeedVirtualController } from './conversation-feed-virtual-controller.svelte.js';
	import type { ConversationViewportPort } from '$lib/chat/transcript/conversation-viewport-port.js';
	import { ConversationFeedItemState } from './conversation-feed-item-state.svelte.js';
	import { ConversationToolGroupState } from './conversation-tool-group-state.svelte.js';
	import { ConversationRetainedRowLookup } from './conversation-retained-row-lookup.js';
	import {
		ConversationFeedAnnouncementBatcher,
		ConversationFeedAnnouncerState,
	} from './conversation-feed-announcer.js';
	import type {
		ScriptRequestLoadStatus,
		ScriptRequestTarget,
	} from '$lib/chat/transcript/script-request-pages.js';

	const EMPTY_PENDING_PERMISSIONS: PendingPermissionRequest[] = [];
	const EMPTY_TOOL_MEMBER_IDS: ReadonlySet<string> = new Set();
	const EMPTY_PROTECTED_KEYS: readonly string[] = [];
	const EMPTY_SCRIPT_ACTIVITIES: ReadonlyMap<string, ScriptActivityPhase> = new Map();

	interface Props {
		chatContext: ConversationMessageChatContext;
		transcript: ActiveTranscriptState;
		agentId: SessionAgentId;
		scrollContainer?: HTMLDivElement | null;
		onscroll?: () => void;
		onUserScrollIntent?: (direction: 'earlier' | 'later' | null) => void;
		onPermissionDecision?: (
			permissionOccurrenceId: string,
			decision: PermissionDecisionPayload & { message?: string },
		) => void;
		onExitPlanMode?: (permissionOccurrenceId: string, choice: string, plan: string) => void;
		pendingPermissionRequests?: readonly PendingPermissionRequest[];
		scriptPolicyTarget?: LiveScriptPolicyTarget;
		onRetry?: () => void;
		onLoadEarlier?: () => void;
		onLoadLater?: () => void;
		isPreparingInitialScroll?: boolean;
		isProcessing?: boolean;
		onForkChat?: (upToSeq?: number) => void;
		onClearBefore?: (ordinal: number) => void;
		onAppendToDraft?: (block: string) => void;
		onGenerateTitleFromMessage?: (message: string, messageSeq?: number) => void | Promise<void>;
		isVisible: boolean;
		announcementsEnabled?: boolean;
		pinnedToBottom: boolean;
		surfaceIdentity: string;
		onViewportPortChange?: (port: ConversationViewportPort | null) => void;
		onPresentationPortChange?: (port: ConversationFeedPresentationPort | null) => void;
		onInitialEndRestored?: () => void;
		onCoverageChange?: () => void;
	}

	let {
		chatContext,
		transcript,
		agentId,
		scrollContainer = $bindable(null),
		onscroll,
		onCoverageChange,
		onUserScrollIntent,
		onPermissionDecision,
		onExitPlanMode,
		pendingPermissionRequests = [],
		scriptPolicyTarget,
		onRetry,
		onLoadEarlier = () => {},
		onLoadLater = () => {},
		isPreparingInitialScroll = false,
		isProcessing = false,
		onForkChat,
		onClearBefore,
		onAppendToDraft,
		onGenerateTitleFromMessage,
		isVisible,
		announcementsEnabled = true,
		pinnedToBottom,
		surfaceIdentity,
		onViewportPortChange,
		onPresentationPortChange,
		onInitialEndRestored,
	}: Props = $props();

	const chatState = $derived(transcript);
	const localSettings = getLocalSettings();
	const remoteSettings = getRemoteSettings();
	let scriptPolicy = $state.raw<ScriptPolicySession | null>(null);
	const scriptPolicyTargetCurrent = $derived(
		scriptPolicyTargetMatchesCurrent(
			scriptPolicy,
			scriptPolicyTarget,
			isVisible,
			chatState.activeChatId,
			chatState.transcriptViewId,
		),
	);
	const currentScriptApproval = $derived(
		scriptPolicyTargetCurrent ? scriptPolicy?.snapshot?.approval ?? null : null,
	);
	const scriptActivityState = $derived(
		scriptActivityStateFor(
			scriptPolicy,
			scriptPolicyTarget,
			isVisible,
			chatState.activeChatId,
			chatState.transcriptViewId,
		),
	);
	const scriptActivities = $derived(
		scriptActivityState.status === 'fresh'
			? new Map(
					scriptActivityState.activities.map(
						(activity) => [activity.toolId, activity.phase] as const,
					),
				)
			: EMPTY_SCRIPT_ACTIVITIES,
	);
	async function loadScriptRequest(target: ScriptRequestTarget): Promise<ScriptRequestLoadStatus> {
		return chatState.loadScriptRequestWindow(target);
	}
	const hiddenBashCommandMatcherFor = createHiddenBashCommandMatcherCache();
	const rootModelCatalog = getModelCatalog();
	const messageActionsAuthoritative = $derived(chatContext.executorBindingAuthoritative ?? true);
	const modelCatalog = $derived(
		rootModelCatalog.forExecutor(messageActionsAuthoritative ? chatContext.executorId : null),
	);

	const supportsForkAtMessage = $derived(
		messageActionsAuthoritative && modelCatalog.supportsForkAtMessage(agentId),
	);
	const canClearBefore = $derived(
		messageActionsAuthoritative && modelCatalog.getAgent(agentId)?.executionPolicy === 'literal',
	);
	const canShowForkAtMessage = $derived(
		canShowForkAtMessageAction({
			supportsForkAtMessage,
		}),
	);
	const canUseForkAtMessage = $derived(
		messageActionsAuthoritative && canUseForkAtMessageAction({
			supportsForkAtMessage,
			supportsForkWhileRunning: modelCatalog.supportsForkWhileRunning(agentId),
			isProcessing,
		}),
	);

	let scrollbarPointerY: number | null = null;

	function handleScrollbarPointerDownCapture(event: PointerEvent): void {
		if (event.button !== 0 || !(event.currentTarget instanceof HTMLElement)) return;
		const target = event.target instanceof Element ? event.target : null;
		const isThumbPickup = Boolean(target?.closest('[data-slot="scroll-area-thumb"]'));
		scrollbarPointerY = event.clientY;
		if (isThumbPickup) {
			onUserScrollIntent?.(null);
			return;
		}
		const thumbRect = event.currentTarget
			.querySelector<HTMLElement>('[data-slot="scroll-area-thumb"]')
			?.getBoundingClientRect();
		const direction = thumbRect
			? conversationScrollbarTrackDirection(event.clientY, thumbRect.top, thumbRect.bottom)
			: null;
		onUserScrollIntent?.(direction);
	}

	function handleScrollbarPointerMove(event: PointerEvent): void {
		if (scrollbarPointerY === null || (event.buttons & 1) === 0) return;
		const direction = conversationScrollbarScrollDirection(scrollbarPointerY, event.clientY);
		scrollbarPointerY = event.clientY;
		if (direction) onUserScrollIntent?.(direction);
	}

	function passiveScrollbarWheel(node: HTMLElement) {
		node.addEventListener('wheel', handleScrollbarWheel, { passive: true });
		return () => node.removeEventListener('wheel', handleScrollbarWheel);
	}

	function handleScrollbarWheel(event: WheelEvent): void {
		const direction = conversationWheelScrollDirection(event.deltaY);
		if (direction) onUserScrollIntent?.(direction);
	}

	function finishScrollbarPointerIntent(): void {
		scrollbarPointerY = null;
		virtualController.finishScrollbarDrag();
	}

	const feedScrollAreaClass = 'relative h-full min-h-0 overflow-hidden';
	const feedViewportClass = $derived(
		cn(
			'h-full overflow-y-auto overscroll-y-contain overflow-x-hidden relative outline-none focus-visible:ring-2 focus-visible:ring-ring',
			CHAT_MAX_WIDTH_FEED_VIEWPORT_CLASS[localSettings.chatMaxWidth],
		),
	);
	const feedContentClass = $derived(
		cn(
			CHAT_FEED_CONTENT_BASE_CLASS,
			CHAT_MAX_WIDTH_FEED_CONTENT_CLASS[localSettings.chatMaxWidth],
			chatState.displayMessageCount > 0 && 'min-h-full justify-end',
			chatState.displayMessageCount === 0 && 'py-3 sm:py-4',
			isPreparingInitialScroll && 'invisible',
		),
	);
	const waitingForMessages = $derived(chatState.isLoadingMessages && chatState.displayMessageCount === 0);
	const showInitialLoading = delayedLoading(() =>
		isVisible && (waitingForMessages || isPreparingInitialScroll) ? chatContext.chatId : null,
	);
	const showEarlierLoadingStatus = $derived(
		!isPreparingInitialScroll &&
			chatState.displayMessageCount > 0 &&
			chatState.pageStates.earlier.status === 'loading' &&
			chatState.pageStates.earlier.error === null,
	);
	const activePendingPermissionRequests = $derived.by(() =>
		pendingPermissionRequests.filter(
			(request) => !request.chatId || request.chatId === chatState.activeChatId,
		),
	);
	const projectedPendingPermissionRequests = $derived(
		visiblePendingPermissionRequests(chatState.visibleRows, activePendingPermissionRequests),
	);
	const projectionState = new ConversationFeedProjectionState();
	const retention = new ConversationFeedRetentionState();
	const itemState = new ConversationFeedItemState();
	const toolGroups = new ConversationToolGroupState();
	const retainedRows = new ConversationRetainedRowLookup();
	const revealWaiters = new Map<
		symbol,
		{ rowId: string; surfaceIdentity: string; resolve: (result: 'applied' | 'cancelled') => void }
	>();

	function settleRevealWaiters(applied: boolean): void {
		for (const [token, waiter] of revealWaiters) {
			const index = projection.model.indexByRowId.get(waiter.rowId);
			const item = index === undefined ? undefined : projection.model.items[index];
			if (
				applied &&
				waiter.surfaceIdentity === surfaceIdentity &&
				item?.kind === 'transcript' &&
				item.item.id === waiter.rowId
			) {
				waiter.resolve('applied');
			} else {
				waiter.resolve('cancelled');
			}
			revealWaiters.delete(token);
		}
	}

	function revealToolGroup(rowId: string): Promise<'applied' | 'cancelled'> {
		return new Promise((resolve) => {
			const token = Symbol('tool-group-reveal');
			revealWaiters.set(token, { rowId, surfaceIdentity, resolve });
			toolGroups.setExpanded([rowId], true);
		});
	}

	function toggleToolGroup(memberIds: readonly string[], expanded: boolean): void {
		if (!expanded) retention.closeAllTransients();
		toolGroups.setExpanded(memberIds, expanded);
	}
	const announcerState = new ConversationFeedAnnouncerState();
	let announcement = $state.raw({ sequence: 0, text: '' });
	const announcementBatcher = new ConversationFeedAnnouncementBatcher((text) => {
		announcement = { sequence: announcement.sequence + 1, text };
	});
	const hiddenBashCommands = $derived(
		hiddenBashCommandMatcherFor(remoteSettings.snapshot?.ui.hiddenBashCommandPatterns ?? []),
	);
	function earlierBoundaryMode(): ConversationFeedProjectionInput['earlierBoundary'] {
		if (
			chatState.pageStates.earlier.status === 'error' ||
			(chatState.pageStates.earlier.status === 'loading' &&
				chatState.pageStates.earlier.error !== null)
		) {
			return 'visible';
		}
		if (localSettings.combineToolUseMessages && chatState.canLoadEarlier) {
			return 'when-collapsed';
		}
		return 'hidden';
	}
	const projectionInput: ConversationFeedProjectionInput = $derived({
		surfaceIdentity,
		rows: chatState.visibleRows,
		chatId: chatState.activeChatId ?? chatContext.chatId,
		bindingStartOrdinal: chatState.rowIndex.lastOwnershipBoundary > 0
			? chatState.rowIndex.lastOwnershipBoundary
			: undefined,
		mutationClock: chatState.feedMutationClock,
		hiddenToolTypes: localSettings.hiddenToolTypes,
		hiddenBashCommands,
		showThinking: localSettings.showThinking,
		combineToolUseMessages: localSettings.combineToolUseMessages,
		expandedToolMemberIds: localSettings.combineToolUseMessages
			? toolGroups.expandedMemberIds
			: EMPTY_TOOL_MEMBER_IDS,
		protectedVirtualKeys: localSettings.combineToolUseMessages
			? retention.retainedKeys
			: EMPTY_PROTECTED_KEYS,
		isLiveWindow: !chatState.hasLaterMessages,
		showRefreshError: chatState.loadStatus === 'error' && chatState.displayMessageCount > 0,
		earlierBoundary: earlierBoundaryMode(),
		showLaterBoundary: chatState.hasLaterMessages || chatState.pageStates.later.status !== 'idle',
		transcriptViewId: chatState.getCursor().transcriptViewId,
		pendingPermissions:
			projectedPendingPermissionRequests.length > 0 && onPermissionDecision
				? projectedPendingPermissionRequests
				: EMPTY_PENDING_PERMISSIONS,
		scriptApprovalId: currentScriptApproval?.approvalId,
		scriptActivities,
	});
	let projection = $state.raw(projectionState.reconcile(untrack(() => projectionInput)));
	let virtualRoot: HTMLDivElement | null = $state(null);

	$effect.pre(() => {
		if (!isVisible) {
			untrack(() => {
				announcerState.reset();
				announcementBatcher.enqueue({ kind: 'clear' });
			});
			return;
		}
		const input = {
			surfaceIdentity,
			rows: chatState.visibleRows,
			mutationClock: chatState.feedMutationClock,
			visible: announcementsEnabled,
			pinnedToBottom,
			isLiveWindow: !chatState.hasLaterMessages,
			detachedStatus: m.chat_feed_new_response_available(),
			hiddenToolTypes: localSettings.hiddenToolTypes,
			hiddenBashCommands,
			floatingPermissionOccurrences: projectionInput.pendingPermissions.map(
				(request) => request.permissionOccurrenceId,
			),
		};
		untrack(() => {
			const update = announcerState.reconcileUpdate(input);
			if (update !== null) announcementBatcher.enqueue(update);
		});
	});

	const virtualController = new ConversationFeedVirtualController({
		get model() {
			return projection.model;
		},
		get geometry() {
			return projection.geometry;
		},
		get projectedDataRevision() {
			return projection.projectedDataRevision;
		},
		get viewport() {
			return scrollContainer;
		},
		get virtualRoot() {
			return virtualRoot;
		},
		get visible() {
			return isVisible;
		},
		get pinned() {
			return pinnedToBottom;
		},
		get retention() {
			return retention;
		},
		onInitialEndRestored: () => onInitialEndRestored?.(),
		revealToolGroup,
	});
	const virtualSnapshot = $derived(virtualController.snapshot);
	const renderedIndexes = $derived(virtualController.renderedIndexes(virtualSnapshot));
	const positions = $derived(virtualSnapshot.positions);

	$effect(() => {
		if (!isVisible) return;
		void projection.geometry.geometryRevision;
		untrack(() => onCoverageChange?.());
	});

	$effect.pre(() => {
		if (!isVisible) return;
		const validRowIds = toolGroups.expandedMemberIds.size > 0 || itemState.hasDisclosureOverrides
			? retainedRows.forRows(chatState.visibleRows) : retainedRows.clear();
		toolGroups.reconcile(surfaceIdentity, validRowIds);
		const input = projectionInput;
		const pendingPermissionOccurrences = new Set(
			activePendingPermissionRequests.map((request) => request.permissionOccurrenceId),
		);
		untrack(() => {
			const nextProjection = projectionState.reconcile(input);
			const applied = virtualController.applyProjection({
				next: nextProjection,
				pinned: pinnedToBottom,
				scrollbarDragActive: scrollbarPointerY !== null,
			});
			if (!applied) {
				settleRevealWaiters(false);
				return;
			}
			projection = nextProjection;
			settleRevealWaiters(true);
			itemState.reconcile(
				input.surfaceIdentity,
				validRowIds,
				pendingPermissionOccurrences,
			);
		});
	});

	$effect(() => {
		onViewportPortChange?.(virtualController);
		return () => onViewportPortChange?.(null);
	});

	function prepareForHide(): void {
		retention.closeAllTransients();
		virtualController.prepareForHide();
	}

	function closeTransients(): void {
		retention.closeAllTransients();
	}

	$effect(() => {
		const port: ConversationFeedPresentationPort = {
			captureRestoreTarget: () =>
				virtualController.captureRestoreTarget(chatState.transcriptViewId, pinnedToBottom),
			closeTransients,
			prepareForHide,
		};
		onPresentationPortChange?.(port);
		return () => onPresentationPortChange?.(null);
	});

	$effect(() => {
		if (!isVisible) return;
		return retention.observeSelection({
			get root() {
				return virtualRoot;
			},
			get visible() {
				return isVisible;
			},
		});
	});

	$effect(() => {
		if (isVisible) return;
		retention.closeAllTransients();
	});

	onDestroy(() => {
		virtualController.destroy();
		settleRevealWaiters(false);
		retention.clear();
		projectionState.reset();
		itemState.clear();
		announcementBatcher.destroy();
		announcerState.reset();
	});
</script>

{#snippet feedContent()}
	{#if chatState.loadStatus === 'error' && chatState.displayMessageCount === 0}
		<div class="text-center text-muted-foreground mt-8">
			<div class="flex items-center justify-center space-x-2">
				<TriangleAlert class="h-4 w-4 text-destructive" />
				<p class="text-sm">{m.chat_feed_failed_to_load()}</p>
			</div>
			{#if chatState.loadError}
				<p class="text-xs mt-1 text-muted-foreground/70">{chatState.loadError}</p>
			{/if}
			{#if onRetry}
				<Button variant="outline" size="sm" class="mt-3" onclick={onRetry}>
					<RefreshCw class="h-3 w-3 mr-1" />
					{m.chat_feed_retry()}
				</Button>
			{/if}
		</div>
	{:else if chatState.displayMessageCount === 0 && !currentScriptApproval}
		<div class="text-center text-muted-foreground mt-8">
			<p class="text-sm">{m.chat_messages_no_messages()}</p>
			<p class="text-xs mt-1">{m.chat_messages_send_first_message()}</p>
		</div>
	{:else}
		<div
			bind:this={virtualRoot}
			class="relative w-full"
			style:height={`${virtualSnapshot.sizerSize}px`}
			style="overflow-anchor: none;"
			data-chat-virtual-sizer
			data-chat-virtual-count={renderedIndexes.length}
			data-chat-virtual-model-count={projection.model.items.length}
			data-chat-virtual-data-revision={projection.projectedDataRevision}
			data-chat-transcript-entry-count={chatState.entries.length}
			data-chat-transcript-first-ordinal={chatState.entries[0]?.ordinal}
			{@attach virtualController.sizer}
		>
			{#each renderedIndexes as index (positions.itemAt(index)!.key)}
				{@const virtualItem = positions.itemAt(index)!}
				{@const itemIndex = projection.model.indexByKey.get(virtualItem.key)}
				{@const item = itemIndex === undefined ? undefined : projection.model.items[itemIndex]}
				{#if item}
					<ConversationFeedVirtualRow
						{isVisible}
						{virtualItem}
						{item}
						controller={virtualController}
						{retention}
						{itemState}
						renderModel={projection.renderModel}
						showThinking={localSettings.showThinking}
						{pendingPermissionRequests}
						{chatContext}
						earlierPageState={chatState.pageStates.earlier}
						laterPageState={chatState.pageStates.later}
						loadError={chatState.loadError}
						{onRetry}
						{onLoadEarlier}
						{onLoadLater}
						{onPermissionDecision}
						{onExitPlanMode}
						onForkChat={canShowForkAtMessage ? onForkChat : undefined}
						onClearBefore={canClearBefore ? onClearBefore : undefined}
						onAppendToDraft={messageActionsAuthoritative ? onAppendToDraft : undefined}
						onGenerateTitleFromMessage={messageActionsAuthoritative ? onGenerateTitleFromMessage : undefined}
						canForkAtMessageNow={canUseForkAtMessage}
						onToggleToolGroup={toggleToolGroup}
						{scriptActivityState}
						onLoadScriptRequest={loadScriptRequest}
					>
						{#snippet scriptApproval(approvalId)}
							{#if scriptPolicy && currentScriptApproval?.approvalId === approvalId}
								<ScriptApprovalRequest session={scriptPolicy} approval={currentScriptApproval} />
							{/if}
						{/snippet}
					</ConversationFeedVirtualRow>
				{/if}
			{/each}
		</div>
	{/if}
{/snippet}

{#if scriptPolicyTarget}
	<ScriptPolicyScope
		target={scriptPolicyTarget}
		active={isVisible}
		authorityKey={chatContext.executorId ?? 'local'}
		onSession={(session) => { scriptPolicy = session; }}
	/>
{/if}

{#snippet loadingIndicator()}
	{#if showInitialLoading() || showEarlierLoadingStatus}
		<div
			class={cn(
				'pointer-events-none absolute left-1/2 z-10 flex size-8 -translate-x-1/2 items-center justify-center rounded-full border border-border bg-background text-muted-foreground shadow-none',
				showEarlierLoadingStatus ? 'top-2' : 'top-1/2 -translate-y-1/2',
			)}
			role={announcementsEnabled ? 'status' : undefined}
			aria-live={announcementsEnabled ? 'polite' : 'off'}
			data-chat-initial-loading-indicator={showEarlierLoadingStatus ? undefined : ''}
			data-chat-earlier-loading-indicator={showEarlierLoadingStatus ? '' : undefined}
		>
			<Loader2 class={cn('size-3.5', !localSettings.reduceMotion && 'motion-safe:animate-spin')} aria-hidden="true" />
			<span class="sr-only">
				{showEarlierLoadingStatus ? m.chat_transcript_loading_earlier() : m.chat_chat_loading_chat_messages()}
			</span>
		</div>
	{/if}
{/snippet}

{#snippet viewportContent()}
		<div class={feedContentClass} data-chat-feed-content>
			{#if !waitingForMessages}
				{@render feedContent()}
			{/if}
		</div>
{/snippet}

{#snippet announcements()}
	<div
		class="sr-only"
		role={announcementsEnabled ? 'status' : undefined}
		aria-live={announcementsEnabled ? 'polite' : 'off'}
		aria-atomic="true"
		data-chat-feed-announcement-sequence={announcement.sequence}
	>
		{#key announcement.sequence}<span>{announcement.text}</span>{/key}
	</div>
	{#if scriptPolicyTarget}
		<div class="sr-only" aria-live={announcementsEnabled ? 'polite' : 'off'} aria-atomic="true">
			{#if currentScriptApproval}
				{#key currentScriptApproval.approvalId}<span>{m.script_approval_title()}</span>{/key}
			{/if}
		</div>
	{/if}
{/snippet}

{#if isIosWebKit()}
	<div class={feedScrollAreaClass} data-chat-scrollbar-auto-hide={localSettings.autoHideChatScrollbar}>
		{@render loadingIndicator()}
		<div
			bind:this={scrollContainer}
			{onscroll}
			tabindex={-1}
			role="region"
			aria-busy={chatState.isLoadingMessages ||
				isPreparingInitialScroll ||
				chatState.pageStates.earlier.status === 'loading' ||
				chatState.pageStates.later.status === 'loading'}
			aria-live="off"
			aria-label={m.chat_messages_region()}
			data-chat-scroll-viewport
			data-chat-pinned-to-bottom={pinnedToBottom}
			data-chat-user-scrolled-up={chatState.isUserScrolledUp}
			class={feedViewportClass}
			{@attach virtualController.viewport}
		>
			{@render viewportContent()}
		</div>
		{@render announcements()}
	</div>
{:else}
	<ScrollAreaPrimitive.Root
		type={localSettings.autoHideChatScrollbar ? 'scroll' : 'auto'}
		class={feedScrollAreaClass}
		data-chat-scrollbar-auto-hide={localSettings.autoHideChatScrollbar}
	>
		{@render loadingIndicator()}
		<ScrollAreaPrimitive.Viewport
			bind:ref={scrollContainer}
			{onscroll}
			tabindex={-1}
			role="region"
			aria-busy={chatState.isLoadingMessages ||
				isPreparingInitialScroll ||
				chatState.pageStates.earlier.status === 'loading' ||
				chatState.pageStates.later.status === 'loading'}
			aria-live="off"
			aria-label={m.chat_messages_region()}
			data-chat-scroll-viewport
			data-chat-pinned-to-bottom={pinnedToBottom}
			data-chat-user-scrolled-up={chatState.isUserScrolledUp}
			class={feedViewportClass}
			{@attach virtualController.viewport}
		>
			{@render viewportContent()}
		</ScrollAreaPrimitive.Viewport>
		<Scrollbar
			orientation="vertical"
			forceMount={localSettings.autoHideChatScrollbar}
			class={cn('w-1.5 pointer-fine:w-3', isPreparingInitialScroll && 'invisible')}
			data-chat-feed-scrollbar
			onpointerdowncapture={handleScrollbarPointerDownCapture}
			{@attach passiveScrollbarWheel}
			onpointermove={handleScrollbarPointerMove}
			onpointerup={finishScrollbarPointerIntent}
			onpointercancel={finishScrollbarPointerIntent}
			onlostpointercapture={finishScrollbarPointerIntent}
		/>
		<ScrollAreaPrimitive.Corner />
		{@render announcements()}
	</ScrollAreaPrimitive.Root>
{/if}

{#if scriptPolicyTargetCurrent && scriptPolicy}
	{#key scriptPolicy}
		<ScriptSessionGrants session={scriptPolicy} {scrollContainer} />
	{/key}
{/if}

<style>
	:global([data-chat-scrollbar-auto-hide='true'] [data-chat-feed-scrollbar]) {
		opacity: 0;
		pointer-events: none;
	}

	:global(
		[data-chat-scrollbar-auto-hide='true']
			[data-chat-feed-scrollbar]:is([data-state='visible'], :active)
	),
	:global([data-chat-scrollbar-auto-hide='true']:has(:focus-visible) [data-chat-feed-scrollbar]) {
		opacity: 1;
		pointer-events: auto;
	}

	@media (hover: hover) and (pointer: fine) {
		:global([data-chat-scrollbar-auto-hide='true']:hover [data-chat-feed-scrollbar]) {
			opacity: 1;
			pointer-events: auto;
		}
	}

	:global(
		[data-chat-scrollbar-auto-hide='true']
			[data-chat-feed-scrollbar]:not(:has([data-scroll-area-thumb]))
	) {
		pointer-events: none;
	}
</style>
