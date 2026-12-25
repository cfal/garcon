import { createStores } from './router-stores';
import { describe, expect, it } from 'vitest';
import { ChatSessionCreatedMessage } from '$shared/ws-events';
import { handleChatCreated } from '../handlers/chat';

describe('handleChatCreated', () => {
	it.each([['', 0], ['chat-1', 1]] as const)('refreshes only for a nonempty chat id "%s"', (chatId, calls) => {
		const ctx = createStores();
		handleChatCreated(new ChatSessionCreatedMessage(chatId), ctx);
		expect(ctx.sessions.quietRefreshChats).toHaveBeenCalledTimes(calls);
	});
});
