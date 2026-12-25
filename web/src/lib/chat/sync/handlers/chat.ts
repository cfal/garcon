import type {
	ChatSessionCreatedMessage,
	ChatSessionStoppedMessage,
	WsFaultMessage,
} from '$shared/ws-events';
import type { LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import * as m from '$lib/paraglide/messages.js';
import { isAbortAcknowledged } from '$shared/chat-types';

export interface ChatEventContext {
	getCurrentChatId: () => string | null;
	appendLocalNotice: (noticeType: LocalNoticeType, content: string) => void;
	refreshChats: () => void;
}

export function handleChatCreated(msg: ChatSessionCreatedMessage, ctx: ChatEventContext) {
	const chatId = msg.chatId;
	if (!chatId) return;
	ctx.refreshChats();
}

export function handleChatAborted(msg: ChatSessionStoppedMessage, ctx: ChatEventContext) {
	const abortedChatId = msg.chatId || ctx.getCurrentChatId();
	if (!isAbortAcknowledged(msg.outcome)) return;

	if (msg.intent === 'stop' && abortedChatId === ctx.getCurrentChatId()) {
		ctx.appendLocalNotice('warning', m.chat_notice_interrupted_by_user());
	}
}

export function handleWsError(msg: WsFaultMessage, ctx: ChatEventContext) {
	ctx.appendLocalNotice('error', msg.error || m.chat_notice_websocket_error());
}
