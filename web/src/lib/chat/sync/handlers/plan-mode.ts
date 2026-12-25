import { isToolUseMessage } from '$shared/chat-types';
import type { ChatMessage } from '$shared/chat-types';
import { queuedComposerOwner } from '../../conversation/effective-agent-owner.js';
import type { ChatSyncPorts } from '../ports.js';

function enterPlanMode(chatId: string, { sessions, conversationUi, agentState }: ChatSyncPorts) {
	const chat = sessions.byId[chatId];
	if (!chat) return;
	const ownsComposer = () => sessions.selectedChatId === chatId &&
		!conversationUi.pendingAgentHandoffs.get(chatId) &&
		!queuedComposerOwner(conversationUi.getExecutionControl(chatId), sessions.byId[chatId]);
	const mode = ownsComposer() ? agentState.permissionMode : chat.permissionMode;
	if (mode && mode !== 'plan') conversationUi.beginPlanModeForChat(chatId, mode);
	sessions.patchChat(chatId, { permissionMode: 'plan' });
	if (ownsComposer()) agentState.permissionMode = 'plan';
}

export function handlePlanModeMessages(
	msg: { chatId?: string | null; messages: ChatMessage[] },
	ctx: ChatSyncPorts,
) {
	const chatId = msg.chatId ?? null;
	if (!chatId || !msg.messages) return;

	for (const chatMsg of msg.messages) {
		if (!isToolUseMessage(chatMsg)) continue;

		if (chatMsg.type === 'enter-plan-mode-tool-use') enterPlanMode(chatId, ctx);

		if (chatMsg.type === 'exit-plan-mode-tool-use') {
			const permissionOccurrenceId = `plan-exit-${chatMsg.toolId}`;
			ctx.conversationUi.updatePendingPermissionsForChat(chatId, (prev) => {
				if (prev.some((request) => request.permissionOccurrenceId === permissionOccurrenceId))
					return prev;
				return [
					...prev,
					{
						permissionOccurrenceId,
						requestedTool: chatMsg,
						chatId,
						receivedAt: new Date(),
					},
				];
			});
		}
	}
}
