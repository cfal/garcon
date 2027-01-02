<script lang="ts">
	import ConversationMessage from './ConversationMessage.svelte';
	import MessageRenderFallback from './MessageRenderFallback.svelte';
	import LocalNoticeRow from './rows/LocalNoticeRow.svelte';
	import {
		isToolUseMessage,
		PermissionRequestMessage,
		ToolResultMessage,
		type ChatMessage,
	} from '$shared/chat-types';
	import type { PendingPermissionRequest } from '$lib/types/chat';
	import type { PermissionDecisionPayload } from '$shared/chat-command-contracts';
	import type { ConversationMessageChatContext } from '$lib/chat/transcript/conversation-message-context.js';
	import type {
		ConversationFeedRenderItem,
		ConversationFeedRenderModel,
		PermissionTerminalState,
	} from '$lib/chat/transcript/conversation-feed-items.js';
	import type { ConversationFeedItemState } from './conversation-feed-item-state.svelte.js';
	import {
		scriptRequestViewIdForRow,
		type ScriptActivityState,
	} from './script-command-status.js';
	import type {
		ScriptRequestLoadStatus,
		ScriptRequestTarget,
	} from '$lib/chat/transcript/script-request-pages.js';

	interface PermissionDecision {
		allow: PermissionDecisionPayload['allow'];
		alwaysAllow?: PermissionDecisionPayload['alwaysAllow'];
		response?: PermissionDecisionPayload['response'];
		message?: string;
	}

	interface Props {
		isVisible?: boolean;
		item: ConversationFeedRenderItem;
		renderModel: ConversationFeedRenderModel;
		showThinking?: boolean;
		pendingPermissionRequests?: readonly PendingPermissionRequest[];
		chatContext?: ConversationMessageChatContext | null;
		onPermissionDecision?: (
			permissionOccurrenceId: string,
			decision: PermissionDecision,
		) => void;
		onExitPlanMode?: (
			permissionOccurrenceId: string,
			choice: string,
			plan: string,
		) => void;
		onForkChat?: (upToSeq?: number) => void;
		onClearBefore?: (ordinal: number) => void;
		onAppendToDraft?: (block: string) => void;
		onGenerateTitleFromMessage?: (message: string, messageSeq?: number) => void | Promise<void>;
		canForkAtMessageNow?: boolean;
		itemState?: ConversationFeedItemState;
		acquireTransientActivity?: (close: () => void) => () => void;
		singleToolHeader?: boolean;
		scriptActivityState?: ScriptActivityState;
		onLoadScriptRequest?: (target: ScriptRequestTarget) => Promise<ScriptRequestLoadStatus>;
	}

	let {
		isVisible = true,
		item,
		renderModel,
		showThinking = true,
		pendingPermissionRequests = [],
		chatContext = null,
		onPermissionDecision,
		onExitPlanMode,
		onForkChat,
		onClearBefore,
		onAppendToDraft,
		onGenerateTitleFromMessage,
		canForkAtMessageNow = true,
		itemState,
		acquireTransientActivity,
		singleToolHeader,
		scriptActivityState,
		onLoadScriptRequest,
	}: Props = $props();

	const pendingPermissionOccurrences = $derived(
		new Set(
			pendingPermissionRequests
				.map((request) => request.permissionOccurrenceId),
		),
	);
	const disclosureState = $derived(itemState?.disclosurePort(item.id));
	const scriptRequestViewId = $derived(item.kind === 'message' ? scriptRequestViewIdForRow(item.id) : null);

	function permissionActionableFor(message: ChatMessage): boolean {
		if (message instanceof PermissionRequestMessage) {
			return pendingPermissionRequests.some((request) => (
				request.permissionOccurrenceId === message.permissionOccurrenceId
				&& request.control?.permissionOccurrenceId === message.permissionOccurrenceId
			));
		}
		if (message.type !== 'exit-plan-mode-tool-use') return false;
		return pendingPermissionOccurrences.has(`plan-exit-${message.toolId}`);
	}

	function permissionTerminalFor(message: ChatMessage): PermissionTerminalState | undefined {
		if (message instanceof PermissionRequestMessage) {
			return renderModel.permissionTerminalByOccurrence.get(message.permissionOccurrenceId);
		}
		if (message.type !== 'exit-plan-mode-tool-use') return undefined;
		const permissionOccurrenceId = `plan-exit-${message.toolId}`;
		if (pendingPermissionOccurrences.has(permissionOccurrenceId)) return undefined;
		return { permissionOccurrenceId, state: 'resolved', allowed: true };
	}
</script>

{#if item.kind === 'local-notice'}
	<svelte:boundary>
		<LocalNoticeRow notice={item.notice} />
		{#snippet failed(error)}
			<MessageRenderFallback {error} />
		{/snippet}
	</svelte:boundary>
{:else}
	{@const message = item.message}
	{@const toolResult = isToolUseMessage(message)
		? renderModel.toolResultByUseRowId.get(item.id)
		: undefined}
	{@const toolResultRowId = isToolUseMessage(message)
		? renderModel.toolResultRowIdByUseRowId.get(item.id)
		: undefined}
	{@const pairedToolUse = message instanceof ToolResultMessage ? item.pairedToolUse : undefined}
	{@const scriptUpdates = isToolUseMessage(message)
		? renderModel.scriptUpdatesByUseRowId.get(item.id)
		: undefined}
	{@const scriptRequestOrdinal = item.kind === 'message' ? item.ordinal : undefined}
	{@const permTerminal = permissionTerminalFor(message)}
	<svelte:boundary>
		<ConversationMessage
			{isVisible}
			{message}
			rowId={item.id}
			inputStatus={item.inputStatus}
			anchorId={item.ordinal === undefined ? undefined : item.id}
			forkUpToSeq={item.ordinal}
			{toolResult}
			{toolResultRowId}
			{pairedToolUse}
			permissionTerminal={permTerminal}
			permissionActionable={permissionActionableFor(message)}
			{onPermissionDecision}
			{onExitPlanMode}
			{showThinking}
			{chatContext}
			{onForkChat}
			{onClearBefore}
			{onAppendToDraft}
			{onGenerateTitleFromMessage}
			{canForkAtMessageNow}
			{disclosureState}
			permissionDraft={itemState
				? (id) => itemState.permissionDraft(id)
				: undefined}
			onPermissionDraftChange={itemState
				? (id, draft) => itemState.setPermissionDraft(id, draft)
				: undefined}
			{acquireTransientActivity}
			{scriptUpdates}
			{singleToolHeader} {scriptActivityState}
			{scriptRequestViewId}
			{scriptRequestOrdinal}
			{onLoadScriptRequest}
		/>
		{#snippet failed(error)}
			<MessageRenderFallback {error} />
		{/snippet}
	</svelte:boundary>
{/if}
