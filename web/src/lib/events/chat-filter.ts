// Determines whether a WebSocket message should be processed by the current
// view, based on chat identity. Global events (sidebar, status) always pass;
// scoped events pass only when they match the active chat.

import type { ServerWsMessage, EventKey } from '$shared/ws-events';

export interface ChatFilterContext {
	selectedChatId: string | null;
	currentChatId: string | null;
	pendingViewChatId: string | null;
}

export type ChatFilterResult = { action: 'process' } | { action: 'skip' };

const GLOBAL_MESSAGE_TYPES = new Set<EventKey>([
	'chat-messages',
	'chat-session-created',
	'chat-session-deleted',
	'chat-processing-updated',
	'chat-activity-updated',
	'chat-transcript-replaced',
	'chat-transient-feed-mutation',
	'chat-execution-control-updated',
	'chat-title-updated',
	'chat-project-path-updated',
	'chat-read-updated-v1',
	'chat-list-refresh-requested',
	// Routed by chat identity in its handler so a background chat retains its
	// notice instead of leaking it into the active conversation.
	'chat-operational-notice',
	'ws-fault',
] satisfies EventKey[]);

// Extracts chatId from any message in the union. Most message types
// carry chatId; returns empty string for those that don't.
function getChatId(message: ServerWsMessage): string {
	if ('chatId' in message) {
		return typeof message.chatId === 'string' ? message.chatId : '';
	}
	return '';
}

export function filterByChat(
	key: EventKey,
	message: ServerWsMessage,
	ctx: ChatFilterContext,
): ChatFilterResult {
	// The keyed failure notice may arrive for a newly forked chat before its reply.
	if (key === 'agent-run-failed' && getChatId(message)) return { action: 'process' };

	if (GLOBAL_MESSAGE_TYPES.has(key)) {
		return { action: 'process' };
	}

	const activeViewChatId = ctx.selectedChatId || ctx.currentChatId || ctx.pendingViewChatId;

	const messageChatId = getChatId(message);

	if (!activeViewChatId || !messageChatId) {
		return { action: 'skip' };
	}

	if (messageChatId !== activeViewChatId) {
		return { action: 'skip' };
	}

	return { action: 'process' };
}
