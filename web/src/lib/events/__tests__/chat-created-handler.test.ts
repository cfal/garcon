import { describe, expect, it, vi } from 'vitest';
import { ChatSessionCreatedMessage } from '$shared/ws-events';
import { handleChatCreated, type ChatEventContext } from '../handlers/chat';

describe('handleChatCreated', () => {
	it.each([['', 0], ['chat-1', 1]] as const)('refreshes only for a nonempty chat id "%s"', (chatId, calls) => {
		const ctx = {
			getCurrentChatId: () => null,
			appendLocalNotice: vi.fn(),
			refreshChats: vi.fn(),
		} satisfies ChatEventContext;
		handleChatCreated(new ChatSessionCreatedMessage(chatId), ctx);
		expect(ctx.refreshChats).toHaveBeenCalledTimes(calls);
	});
});
