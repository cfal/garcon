<script lang="ts">
	import { onDestroy, type Snippet } from 'svelte';
	import type { VirtualItem } from '$lib/virt/virtual-list-types.js';
	import ConversationFeedVirtualItem from './ConversationFeedVirtualItem.svelte';
	import type { ConversationFeedVirtualController } from './conversation-feed-virtual-controller.svelte.js';
	import type { ConversationFeedRetentionState } from './conversation-feed-retention-state.svelte.js';
	import type { ConversationVirtualFeedItem } from './conversation-feed-virtual-items.js';
	import type { ConversationFeedRenderModel } from '$lib/chat/transcript/conversation-feed-items.js';
	import type { TranscriptPageState } from '$lib/chat/transcript/transcript-page-progress.js';
	import type { PendingPermissionRequest } from '$lib/types/chat';
	import type { ConversationMessageChatContext } from '$lib/chat/transcript/conversation-message-context.js';
	import type { PermissionDecisionPayload } from '$shared/chat-command-contracts';
	import type { ConversationFeedItemState } from './conversation-feed-item-state.svelte.js';
	import type { ScriptActivityState } from './script-command-status.js';
	import type {
		ScriptRequestLoadStatus,
		ScriptRequestTarget,
	} from '$lib/chat/transcript/transcript-anchor-demand.js';
	import MessageRenderFallback from './MessageRenderFallback.svelte';

	interface PermissionDecision {
		allow: PermissionDecisionPayload['allow'];
		alwaysAllow?: PermissionDecisionPayload['alwaysAllow'];
		response?: PermissionDecisionPayload['response'];
		message?: string;
	}

	interface Props {
		isVisible: boolean;
		virtualItem: VirtualItem;
		item: ConversationVirtualFeedItem;
		controller: ConversationFeedVirtualController;
		retention: ConversationFeedRetentionState;
		renderModel: ConversationFeedRenderModel;
		showThinking: boolean;
		pendingPermissionRequests: readonly PendingPermissionRequest[];
		chatContext?: ConversationMessageChatContext | null;
		earlierPageState: TranscriptPageState;
		laterPageState: TranscriptPageState;
		loadError?: string | null;
		onRetry?: () => void;
		onLoadEarlier: () => void;
		onLoadLater: () => void;
		onPermissionDecision?: (permissionOccurrenceId: string, decision: PermissionDecision) => void;
		onExitPlanMode?: (permissionOccurrenceId: string, choice: string, plan: string) => void;
		onForkChat?: (upToSeq?: number) => void;
		onClearBefore?: (ordinal: number) => void;
		onAppendToDraft?: (block: string) => void;
		onGenerateTitleFromMessage?: (message: string, messageSeq?: number) => void | Promise<void>;
		canForkAtMessageNow: boolean;
		itemState: ConversationFeedItemState;
		onToggleToolGroup?: (memberIds: readonly string[], expanded: boolean) => void;
		scriptApproval?: Snippet<[approvalId: string]>;
		scriptActivityState?: ScriptActivityState;
		onLoadScriptRequest?: (target: ScriptRequestTarget) => Promise<ScriptRequestLoadStatus>;
	}

	let {
		isVisible,
		virtualItem,
		item,
		controller,
		retention,
		renderModel,
		showThinking,
		pendingPermissionRequests,
		chatContext = null,
		earlierPageState,
		laterPageState,
		loadError = null,
		onRetry,
		onLoadEarlier,
		onLoadLater,
		onPermissionDecision,
		onExitPlanMode,
		onForkChat,
		onClearBefore,
		onAppendToDraft,
		onGenerateTitleFromMessage,
		canForkAtMessageNow,
		itemState,
		onToggleToolGroup = () => {},
		scriptApproval,
		scriptActivityState,
		onLoadScriptRequest,
	}: Props = $props();

	let wrapper: HTMLDivElement;
	let releaseFocus: (() => void) | null = null;
	function handleFocusIn(): void {
		releaseFocus ??= retention.acquire(item.key, 'focus');
	}

	function handleFocusOut(): void {
		queueMicrotask(() => {
			if (wrapper?.contains(document.activeElement)) return;
			releaseFocus?.();
			releaseFocus = null;
		});
	}

	onDestroy(() => releaseFocus?.());
</script>

<div
	bind:this={wrapper}
	class="absolute inset-x-0 top-0 w-full"
	style:transform={`translateY(${virtualItem.start}px)`}
	data-index={virtualItem.index}
	data-chat-virtual-item={item.key}
	role="presentation"
	onfocusin={handleFocusIn}
	onfocusout={handleFocusOut}
	{@attach controller.item(virtualItem.key)}
>
	<svelte:boundary>
		{#if item.kind === 'script-approval'}
			{@render scriptApproval?.(item.approvalId)}
		{:else}
			<ConversationFeedVirtualItem
				{isVisible}
				{item}
				{renderModel}
				{showThinking}
				{pendingPermissionRequests}
				{chatContext}
				{earlierPageState}
				{laterPageState}
				{loadError}
				{onRetry}
				{onLoadEarlier}
				{onLoadLater}
				{onPermissionDecision}
				{onExitPlanMode}
				{onForkChat}
				{onClearBefore}
				{onAppendToDraft}
				{onGenerateTitleFromMessage}
				{canForkAtMessageNow}
				{itemState}
				{onToggleToolGroup}
				acquireTransientActivity={(close) => retention.acquireTransient(item.key, close)}
				{scriptActivityState}
				{onLoadScriptRequest}
			/>
		{/if}
		{#snippet failed(error)}
			<MessageRenderFallback {error} />
		{/snippet}
	</svelte:boundary>
</div>
