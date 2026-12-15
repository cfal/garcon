import {
	PermissionRequestMessage,
	PermissionResolvedMessage,
	PermissionCancelledMessage,
	PermissionExpiredMessage,
	type ChatMessage,
} from '$shared/chat-types';
import type { ConversationUiPort } from '$lib/chat/conversation/conversation-ui-state.svelte.js';

export interface PermissionLifecycleContext {
	conversationUi: Pick<ConversationUiPort, 'updatePendingPermissionsForChat'>;
	markTurnRunning: (chatId: string) => void;
}

export function handlePermissionLifecycleFromBatch(
	msg: { chatId?: string | null; messages: ChatMessage[] },
	ctx: PermissionLifecycleContext,
) {
	const chatId = msg.chatId ?? null;
	if (!chatId || !msg.messages) return;

	for (const entry of msg.messages) {
		if (entry instanceof PermissionRequestMessage) {
			let requestAdded = false;
			ctx.conversationUi.updatePendingPermissionsForChat(chatId, (previous) => {
				if (
					previous.some(
						(request) => request.permissionOccurrenceId === entry.permissionOccurrenceId,
					)
				)
					return previous;
				requestAdded = true;
				return [
					...previous,
					{
						permissionOccurrenceId: entry.permissionOccurrenceId,
						requestedTool: entry.requestedTool,
						reason: entry.reason,
						chatId,
						receivedAt: new Date(),
					},
				];
			});
			if (requestAdded) ctx.markTurnRunning(chatId);
		}

		if (
			entry instanceof PermissionResolvedMessage ||
			entry instanceof PermissionCancelledMessage ||
			entry instanceof PermissionExpiredMessage
		) {
			ctx.conversationUi.updatePendingPermissionsForChat(chatId, (previous) => {
				const remaining = previous.filter(
					(request) => request.permissionOccurrenceId !== entry.permissionOccurrenceId,
				);
				return remaining.length === previous.length ? previous : remaining;
			});
		}
	}
}
