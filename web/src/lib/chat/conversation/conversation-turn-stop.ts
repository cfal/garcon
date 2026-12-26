import { interruptAndSendChat, stopChat } from '$lib/api/chats.js';
import { isStopSatisfied } from '$shared/chat-types';
import { createClientCommandId } from '$lib/chat/conversation/client-command-id.js';
import * as m from '$lib/paraglide/messages.js';
import type { SessionControllerDeps } from './conversation-session-controller-types.js';
import { errorDetail } from './conversation-submission-helpers.js';

type TurnStopDeps = Pick<
	SessionControllerDeps,
	'sessions' | 'chatState' | 'conversationUi' | 'lifecycleForChat' | 'requestProcessingSnapshot'
>;

export function requestTurnStop(deps: TurnStopDeps, chatId: string): Promise<void> {
	return stopTurn(deps, chatId, stopChat);
}

export function requestInterruptAndSend(deps: TurnStopDeps, chatId: string): Promise<void> {
	return stopTurn(deps, chatId, (request) => {
		deps.chatState.clearLocalNoticesForChat(chatId);
		return interruptAndSendChat(request);
	});
}

function stopTurn(
	deps: TurnStopDeps,
	chatId: string,
	request: typeof stopChat | typeof interruptAndSendChat,
): Promise<void> {
	const response = deps.conversationUi.captureExecutionResponse();
	const chat = deps.sessions.byId[chatId];
	if (!chat) return Promise.resolve();
	const lifecycle = deps.lifecycleForChat(chatId);
	if (lifecycle.loadingStatus?.canInterrupt === false) return Promise.resolve();
	const clientRequestId = createClientCommandId();
	const previous = lifecycle.beginStopping(chatId, clientRequestId);
	const restore = () => lifecycle.restoreStopping(chatId, clientRequestId, previous);
	const appendFailure = (detail: string) => {
		if (!deps.sessions.byId[chatId]) return;
		deps.chatState.appendLocalNoticeForChat(
			chatId,
			'error',
			m.chat_notice_failed_stop_chat({ detail }),
		);
	};
	return request({
		clientRequestId,
		chatId,
		agentId: chat.agentId,
	})
		.then(async (result) => {
			if (deps.sessions.byId[chatId]) {
				response.setExecutionControlFromLiveUpdate(chatId, result.control);
			}
			await deps.requestProcessingSnapshot('stop-probe').catch(() => undefined);
			if (isStopSatisfied(result.outcome)) return;
			restore();
			appendFailure(m.chat_notice_stop_request_failed());
		})
		.catch((error) => {
			restore();
			appendFailure(errorDetail(error));
		});
}
