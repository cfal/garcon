import { createStores } from './router-stores';
import { describe, it, expect } from 'vitest';
import { handleChatAborted } from '../handlers/chat';
import { ChatSessionStoppedMessage } from '$shared/ws-events';

describe('handleChatAborted', () => {
	it('does not record a failed Stop as a stopped turn', () => {
		const ctx = createStores();
		handleChatAborted(new ChatSessionStoppedMessage('chat-a', 'failed', 'stop'), ctx);
		expect(ctx.lifecycles.recordStopped).not.toHaveBeenCalled();
	});

	it('records a satisfied Stop even if the interruption notice throws', () => {
		const ctx = createStores();
		const error = new Error('notice failed');
		ctx.panels.appendLocalNotice = () => { throw error; };
		expect(() => handleChatAborted(new ChatSessionStoppedMessage('chat-a', 'interrupt-requested', 'stop'), ctx)).toThrow(error);
		expect(ctx.lifecycles.recordStopped).toHaveBeenCalledWith('chat-a');
	});

	it('preserves successor-turn metadata and permission requests', () => {
		const ctx = createStores();

		handleChatAborted(
			new ChatSessionStoppedMessage('chat-a', 'interrupt-requested', 'interrupt-and-send'),
			ctx,
		);

		expect(ctx.panels.appendLocalNotice).not.toHaveBeenCalled();
	});

	it('leaves lifecycle cleanup to processing phases after plain Stop acknowledgement', () => {
		const ctx = createStores();

		handleChatAborted(
			new ChatSessionStoppedMessage('chat-a', 'interrupt-requested', 'stop'),
			ctx,
		);

		expect(ctx.panels.appendLocalNotice).toHaveBeenCalledWith('chat-a', 'warning', 'Chat interrupted by user.');
	});

	it('does not report an already-idle Stop as an interruption', () => {
		const ctx = createStores();

		handleChatAborted(
			new ChatSessionStoppedMessage('chat-a', 'already-idle', 'stop'),
			ctx,
		);

		expect(ctx.panels.appendLocalNotice).not.toHaveBeenCalled();
	});
});
