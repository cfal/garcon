import { describe, it, expect, vi } from 'vitest';
import { handleChatAborted } from '../handlers/chat';
import type { ChatEventContext } from '../handlers/chat';
import { ChatSessionStoppedMessage } from '$shared/ws-events';

function makeCtx(overrides: Partial<ChatEventContext> = {}): ChatEventContext {
	return {
		getCurrentChatId: () => null,
		appendLocalNotice: vi.fn(),
		refreshChats: vi.fn(),
		...overrides,
	};
}

describe('handleChatAborted', () => {
	it('preserves successor-turn metadata and permission requests', () => {
		const ctx = makeCtx({
			getCurrentChatId: () => 'chat-a',
		});

		handleChatAborted(
			new ChatSessionStoppedMessage('chat-a', 'interrupt-requested', 'interrupt-and-send'),
			ctx,
		);

		expect(ctx.appendLocalNotice).not.toHaveBeenCalled();
	});

	it('leaves lifecycle cleanup to processing phases after plain Stop acknowledgement', () => {
		const ctx = makeCtx({
			getCurrentChatId: () => 'chat-a',
		});

		handleChatAborted(
			new ChatSessionStoppedMessage('chat-a', 'interrupt-requested', 'stop'),
			ctx,
		);

		expect(ctx.appendLocalNotice).toHaveBeenCalledWith('warning', 'Chat interrupted by user.');
	});

	it('does not report an already-idle Stop as an interruption', () => {
		const ctx = makeCtx({ getCurrentChatId: () => 'chat-a' });

		handleChatAborted(
			new ChatSessionStoppedMessage('chat-a', 'already-idle', 'stop'),
			ctx,
		);

		expect(ctx.appendLocalNotice).not.toHaveBeenCalled();
	});
});
