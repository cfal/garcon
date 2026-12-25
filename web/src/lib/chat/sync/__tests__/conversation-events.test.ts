import { expect, it, vi } from 'vitest';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import { ConversationEvents } from '../conversation-events.js';

it('isolates receive and flush failures and keeps a replacement receiver attached', () => {
	const socket = openPushFixture();
	const events = new ConversationEvents(socket.ws);
	const diagnostic = vi.spyOn(console, 'error').mockImplementation(() => {});
	const deletion = { type: 'chat-session-deleted', chatId: 'chat-a' };
	const notice = {
		type: 'chat-operational-notice', chatId: 'chat-a', noticeType: 'info',
		content: 'notice', timestamp: '2026-01-01T00:00:00.000Z',
	};
	const failure = new Error('handler failed');
	const receive = vi.fn().mockImplementationOnce(() => { throw failure; });
	const flush = vi.fn(() => { throw failure; });
	try {
		socket.open();
		const detach = events.mount({ receive, flush });
		socket.send(notice);
		socket.send(notice);
		expect(receive).toHaveBeenCalledTimes(2);
		expect(receive).toHaveBeenLastCalledWith(expect.objectContaining(notice));
		socket.send(deletion);
		expect(receive).toHaveBeenLastCalledWith(expect.objectContaining(deletion));
		expect(diagnostic).toHaveBeenCalledTimes(2);
		const next = vi.fn();
		const detachNext = events.mount({ receive: next, flush });
		detach();
		socket.send(notice);
		detachNext();
		socket.send(notice);
		expect(next).toHaveBeenCalledOnce();
	} finally {
		events.destroy();
		socket.close();
		diagnostic.mockRestore();
	}
});
