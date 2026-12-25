import { describe, expect, it, vi } from 'vitest';
import { ChatExecutionControlUpdatedMessage } from '$shared/ws-events';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { handleExecutionControlUpdated, type QueueContext } from '../handlers/queue';

function makeContext(
	setExecutionControlFromLiveUpdate: (chatId: string, control: ChatExecutionControlState) => boolean,
): QueueContext {
	return {
		conversationUi: { setExecutionControlFromLiveUpdate },
	};
}

describe('queue routing integration', () => {
	it('applies execution-control updates for background chats', () => {
		const setExecutionControlFromLiveUpdate = vi.fn(() => true);
		const control = {
			serverInstanceId: 'server-instance-test',
			queue: {
				entries: [],
				steeringEntryId: null,
				recentlyDispatched: [],
				pause: null,
				reorderRevision: 0,
			},
			version: 3,
			updatedAt: '2026-07-16T00:00:00.000Z',
		};
		const message = new ChatExecutionControlUpdatedMessage('chat-b', control);
		handleExecutionControlUpdated(message, makeContext(setExecutionControlFromLiveUpdate));

		expect(setExecutionControlFromLiveUpdate).toHaveBeenCalledWith('chat-b', control);
	});
});
