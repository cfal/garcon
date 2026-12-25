import type {
	ChatTitleUpdatedMessage,
	ChatSessionDeletedWsMessage,
	ChatReadUpdatedV1Message,
	ChatListRefreshRequestedMessage,
	ChatProjectPathUpdatedMessage,
} from '$shared/ws-events';

import { goto } from '$app/navigation';
import { resolve } from '$app/paths';
import { gotoChat } from '../../actions/chat-navigation.js';
import type { ChatSyncPorts } from '../ports.js';

function navigateAwayFromChat(chatId: string, { sessions }: ChatSyncPorts) {
	if (sessions.selectedChatId !== chatId) return;
	const idx = sessions.order.indexOf(chatId);
	const neighborId = sessions.order[idx - 1] ?? sessions.order[idx + 1] ?? null;
	sessions.setSelectedChatId(neighborId);
	if (neighborId) void gotoChat(neighborId);
	else void goto(resolve('/'));
}

export function handleChatTitle(msg: ChatTitleUpdatedMessage, ctx: ChatSyncPorts) {
	if (!msg.chatId || !msg.title) return;
	ctx.sessions.patchChat(msg.chatId, { title: msg.title });
}

export function handleChatDeleted(msg: ChatSessionDeletedWsMessage, ctx: ChatSyncPorts) {
	if (!msg.chatId) return;
	navigateAwayFromChat(msg.chatId, ctx);
	ctx.sessions.applyServerDeletion(msg.chatId);
	void ctx.sessions.quietRefreshChats();
	ctx.clearDeletedChat(msg.chatId);
	ctx.chatState.discardChat(msg.chatId);
	ctx.panels.removeChat(msg.chatId);
	ctx.chatDrafts?.discardChat(msg.chatId);
}

export function handleChatReadUpdated(msg: ChatReadUpdatedV1Message, ctx: ChatSyncPorts) {
	if (!msg.chatId || !msg.lastReadAt) return;
	ctx.sessions.patchLastReadAt(msg.chatId, msg.lastReadAt);
}

export function handleChatProjectPathUpdated(
	msg: ChatProjectPathUpdatedMessage,
	ctx: ChatSyncPorts,
) {
	if (!msg.chatId || !msg.projectPath) return;
	ctx.sessions.patchChat(msg.chatId, {
		projectPath: msg.projectPath,
	});
}

export function handleChatListInvalidated(
	msg: ChatListRefreshRequestedMessage,
	ctx: ChatSyncPorts,
) {
	if (!msg.chatId && msg.reason !== 'metadata-repaired') return;
	void ctx.sessions.quietRefreshChats();
}
