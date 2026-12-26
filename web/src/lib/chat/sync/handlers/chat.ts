import type { ChatSessionCreatedMessage, ChatSessionStoppedMessage, WsFaultMessage } from '$shared/ws-events';
import type { LocalNoticeType } from '../../transcript/local-notice.js';
import * as m from '$lib/paraglide/messages.js';
import { isAbortAcknowledged, isStopSatisfied } from '$shared/chat-types';
import type { ChatSyncPorts } from '../ports.js';

function appendNotice({ sessions, panels, chatState }: ChatSyncPorts, kind: LocalNoticeType, content: string) {
	if (sessions.selectedChatId) panels.appendLocalNotice(sessions.selectedChatId, kind, content);
	else chatState.appendLocalNotice(kind, content);
}

export function handleChatCreated(msg: ChatSessionCreatedMessage, { sessions }: ChatSyncPorts) {
	if (msg.chatId) void sessions.quietRefreshChats();
}

export function handleChatAborted({ chatId, outcome, intent }: ChatSessionStoppedMessage, ports: ChatSyncPorts) {
	try {
		const current = ports.lifecycle.currentChatId;
		if (chatId !== (ports.sessions.selectedChat?.id || current)) return;
		if (intent === 'stop' && chatId === current && isAbortAcknowledged(outcome)) {
			appendNotice(ports, 'warning', m.chat_notice_interrupted_by_user());
		}
	} finally {
		if (isStopSatisfied(outcome)) ports.lifecycles.recordStopped(chatId);
	}
}

export function handleWsError(msg: WsFaultMessage, { sessions, panels }: ChatSyncPorts) {
	if (!sessions.selectedChatId) return;
	panels.appendServerNotice(sessions.selectedChatId, 'error', msg.error || m.chat_notice_websocket_error());
}
