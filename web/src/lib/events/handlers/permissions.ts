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
}

export function handlePermissionLifecycleFromBatch(
	msg: { chatId?: string | null; messages: ChatMessage[] },
	ctx: PermissionLifecycleContext,
) {
	const chatId = msg.chatId ?? null;
	if (!chatId || !msg.messages) return;

	for (const entry of msg.messages) {
		if (entry instanceof PermissionRequestMessage) {
			ctx.conversationUi.updatePendingPermissionsForChat(chatId, (previous) => {
				if (
					previous.some(
						(request) => request.permissionOccurrenceId === entry.permissionOccurrenceId,
					)
				)
					return previous;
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
