import type { AgentRunFinishedMessage, AgentRunFailedMessage } from '$shared/ws-events';
import * as m from '$lib/paraglide/messages.js';
import type { ChatSyncPorts } from '../ports.js';

export function handleAgentComplete({ chatId, turnId }: AgentRunFinishedMessage, ports: ChatSyncPorts) {
	const { sessions, lifecycles, lifecycle, conversationUi } = ports;
	try {
		if (chatId !== (sessions.selectedChat?.id || lifecycle.currentChatId)) return;
		if (sessions.isChatProcessing(chatId)) return;
		lifecycles.clearTurnStatus(chatId);
		conversationUi.clearTurnPermissionRequestsForChat(chatId);
	} finally {
		lifecycles.recordTurnEnded(chatId, turnId);
	}
}

export function handleAgentError({ chatId, turnId, error }: AgentRunFailedMessage, ports: ChatSyncPorts) {
	const { sessions, lifecycles, panels, conversationUi } = ports;
	try {
		const successor = sessions.isChatProcessing(chatId);
		if (!successor) lifecycles.clearTurnStatus(chatId);
		panels.appendServerNotice(chatId, 'error', error || m.chat_notice_agent_error());
		if (!successor) conversationUi.clearPendingPermissionsForChat(chatId);
	} finally {
		lifecycles.recordTurnEnded(chatId, turnId);
	}
}
