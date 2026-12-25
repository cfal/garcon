import { createStores } from './router-stores';
import { describe, expect, it, vi } from 'vitest';
import {
	handleChatTitle,
	handleChatDeleted,
	handleChatReadUpdated,
	handleChatProjectPathUpdated,
	handleChatListInvalidated,
} from '../handlers/sidebar';
import {
	ChatTitleUpdatedMessage,
	ChatSessionDeletedWsMessage,
	ChatReadUpdatedV1Message,
	ChatProjectPathUpdatedMessage,
	ChatListRefreshRequestedMessage,
	parseServerWsMessage,
} from '$shared/ws-events';

function createSidebarContext() {
	const ctx = createStores();
	ctx.sessions.selectedChatId = 'chat-1';
	ctx.sessions.order = ['chat-1'];
	return ctx;
}

describe('handleChatTitle', () => {
	it('patches the title for a valid message', () => {
		const ctx = createSidebarContext();

		handleChatTitle(new ChatTitleUpdatedMessage('chat-1', 'New Title'), ctx);

		expect(ctx.sessions.patchChat).toHaveBeenCalledWith('chat-1', { title: 'New Title' });
	});

	it('does nothing when chatId is missing', () => {
		const ctx = createSidebarContext();

		handleChatTitle(new ChatTitleUpdatedMessage('', 'New Title'), ctx);

		expect(ctx.sessions.patchChat).not.toHaveBeenCalled();
	});

	it('does nothing when title is missing', () => {
		const ctx = createSidebarContext();

		handleChatTitle(new ChatTitleUpdatedMessage('chat-1', ''), ctx);

		expect(ctx.sessions.patchChat).not.toHaveBeenCalled();
	});
});

describe('handleChatDeleted', () => {
	it('selects the previous neighbour before removing the selected chat', () => {
		const ctx = createSidebarContext();
		ctx.sessions.order = ['previous', 'chat-1', 'next'];
		handleChatDeleted(new ChatSessionDeletedWsMessage('chat-1'), ctx);
		expect(ctx.sessions.setSelectedChatId).toHaveBeenCalledWith('previous');
	});

	it('navigates away then removes the chat transcript', () => {
		const ctx = createSidebarContext();

		handleChatDeleted(new ChatSessionDeletedWsMessage('chat-1'), ctx);

		expect(ctx.sessions.setSelectedChatId).toHaveBeenCalledWith(null);
		expect(ctx.sessions.applyServerDeletion).toHaveBeenCalledWith('chat-1');
		expect(ctx.clearDeletedChat).toHaveBeenCalledWith('chat-1');
		expect(ctx.panels.removeChat).toHaveBeenCalledWith('chat-1');
		expect(ctx.sessions.quietRefreshChats).toHaveBeenCalledOnce();
		const navOrder = vi.mocked(ctx.sessions.setSelectedChatId).mock.invocationCallOrder[0];
		const removeOrder = vi.mocked(ctx.sessions.applyServerDeletion).mock.invocationCallOrder[0];
		expect(navOrder).toBeLessThan(removeOrder);
	});

	it('does nothing when chatId is missing', () => {
		const ctx = createSidebarContext();

		handleChatDeleted(new ChatSessionDeletedWsMessage(''), ctx);

		expect(ctx.sessions.setSelectedChatId).not.toHaveBeenCalled();
		expect(ctx.sessions.applyServerDeletion).not.toHaveBeenCalled();
		expect(ctx.clearDeletedChat).not.toHaveBeenCalled();
		expect(ctx.panels.removeChat).not.toHaveBeenCalled();
		expect(ctx.sessions.quietRefreshChats).not.toHaveBeenCalled();
	});
});

describe('handleChatReadUpdated', () => {
	it('calls patchLastReadAt with correct args', () => {
		const ctx = createSidebarContext();

		handleChatReadUpdated(new ChatReadUpdatedV1Message('chat-1', '2026-02-25T12:00:00.000Z'), ctx);

		expect(ctx.sessions.patchLastReadAt).toHaveBeenCalledWith('chat-1', '2026-02-25T12:00:00.000Z');
	});

	it('does nothing when chatId is missing', () => {
		const ctx = createSidebarContext();

		handleChatReadUpdated(new ChatReadUpdatedV1Message('', '2026-02-25T12:00:00.000Z'), ctx);

		expect(ctx.sessions.patchLastReadAt).not.toHaveBeenCalled();
	});
});

describe('handleChatProjectPathUpdated', () => {
	it('preserves filesystem identity from the wire through sidebar publication', () => {
		const ctx = createSidebarContext();
		const original = new ChatProjectPathUpdatedMessage('chat-1', '/workspace/project ', '/workspace/project ', ' /workspace/previous ');
		const message = parseServerWsMessage(JSON.parse(JSON.stringify(original)));
		expect(message).toEqual(original);
		if (message?.type !== 'chat-project-path-updated') throw new Error('Expected project update');
		handleChatProjectPathUpdated(message, ctx);
		expect(ctx.sessions.patchChat).toHaveBeenCalledWith('chat-1', { projectPath: original.projectPath });
		for (const field of ['projectPath', 'effectiveProjectKey', 'previousProjectPath']) {
			expect(parseServerWsMessage({ ...original, [field]: '   ' })).toBeNull();
		}
	});

	it('patches the project path for a valid message', () => {
		const ctx = createSidebarContext();

		handleChatProjectPathUpdated(
			new ChatProjectPathUpdatedMessage(
				'chat-1',
				'/workspace/worktree',
				'/workspace/worktree',
				'/workspace/repo',
			),
			ctx,
		);

		expect(ctx.sessions.patchChat).toHaveBeenCalledWith('chat-1', {
			projectPath: '/workspace/worktree',
		});
	});

	it('does nothing when chatId is missing', () => {
		const ctx = createSidebarContext();

		handleChatProjectPathUpdated(
			new ChatProjectPathUpdatedMessage(
				'',
				'/workspace/worktree',
				'/workspace/worktree',
				'/workspace/repo',
			),
			ctx,
		);

		expect(ctx.sessions.patchChat).not.toHaveBeenCalled();
	});
});

describe('handleChatListInvalidated', () => {
	it('calls refreshChats when chatId is present', () => {
		const ctx = createSidebarContext();

		handleChatListInvalidated(
			new ChatListRefreshRequestedMessage('chats-reordered', 'chat-1'),
			ctx,
		);

		expect(ctx.sessions.quietRefreshChats).toHaveBeenCalledTimes(1);
	});

	it('does nothing when chatId is missing', () => {
		const ctx = createSidebarContext();

		handleChatListInvalidated(new ChatListRefreshRequestedMessage('archive-toggled', ''), ctx);

		expect(ctx.sessions.quietRefreshChats).not.toHaveBeenCalled();
	});
});
