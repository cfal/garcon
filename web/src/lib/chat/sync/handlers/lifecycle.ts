import type { AgentRunFinishedMessage, AgentRunFailedMessage } from '$shared/ws-events';
import type { LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import type { ConversationUiPort } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import * as m from '$lib/paraglide/messages.js';

export interface LifecycleContext {
	getCurrentChatId: () => string | null;
	appendServerNotice: (chatId: string, noticeType: LocalNoticeType, content: string) => void;
	conversationUi: Pick<
		ConversationUiPort,
		'clearPendingPermissionsForChat' | 'clearTurnPermissionRequestsForChat'
	>;
	clearTurnStatus: (chatId?: string | null) => void;
	isChatProcessing: (chatId?: string | null) => boolean;
}

export function handleAgentComplete(msg: AgentRunFinishedMessage, ctx: LifecycleContext) {
	const completedChatId = msg.chatId || ctx.getCurrentChatId();
	const successorIsProcessing = ctx.isChatProcessing(completedChatId);

	if (!successorIsProcessing) ctx.clearTurnStatus(completedChatId);

	if (!successorIsProcessing && completedChatId) {
		ctx.conversationUi.clearTurnPermissionRequestsForChat(completedChatId);
	}
}

export function handleAgentError(msg: AgentRunFailedMessage, ctx: LifecycleContext) {
	const errorChatId = msg.chatId || ctx.getCurrentChatId();
	const successorIsProcessing = ctx.isChatProcessing(errorChatId);

	if (!successorIsProcessing) ctx.clearTurnStatus(errorChatId);

	ctx.appendServerNotice(msg.chatId, 'error', msg.error || m.chat_notice_agent_error());
	if (!successorIsProcessing && errorChatId) {
		ctx.conversationUi.clearPendingPermissionsForChat(errorChatId);
	}
}
