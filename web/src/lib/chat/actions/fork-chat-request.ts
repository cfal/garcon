import * as m from '$lib/paraglide/messages.js';
import { forkChat, type ForkChatParams } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import type { ForkChatResponse } from '$shared/chat-command-contracts';
import { createClientCommandId } from '$lib/chat/conversation/client-command-id.js';
import { errorDetail } from '$lib/chat/conversation/conversation-submission-helpers.js';
import {
	CommandOutcomeUnknownError,
	submitReplayedCommand,
} from '$lib/chat/conversation/idempotent-command.js';

export async function requestChatFork(
	request: Omit<ForkChatParams, 'clientRequestId'>,
	confirmHandoffFork: ((reason: string) => Promise<boolean>) | undefined,
): Promise<ForkChatResponse | null> {
	const params: ForkChatParams = { ...request, clientRequestId: createClientCommandId() };
	try {
		return await submitReplayedCommand(() => forkChat(params));
	} catch (error) {
		if (!isHandoffForkConfirmationError(error) || !confirmHandoffFork) throw error;
		if (!(await confirmHandoffFork(error.message))) return null;
		return submitReplayedCommand(() => forkChat({ ...params, allowHandoffFork: true }));
	}
}

export function isHandoffForkConfirmationError(error: unknown): error is ApiError {
	return error instanceof ApiError && error.errorCode === 'TRANSCRIPT_NOT_YET_PERSISTED';
}

export function forkFailureNotice(error: unknown): string {
	return error instanceof CommandOutcomeUnknownError
		? m.chat_notice_fork_outcome_unconfirmed()
		: m.chat_notice_failed_fork_chat({ detail: errorDetail(error) });
}
