import { describe, expect, it } from 'vitest';
import { filterByChat } from '../chat-filter';
import { AgentRunFinishedMessage, ChatMessagesMessage } from '$shared/ws-events';
import { emptyChatExecutionControlState } from '$shared/chat-execution-control';

describe('filterByChat', () => {
	const ctx = {
		selectedChatId: 'chat-a',
		currentChatId: null,
	};

	it('processes chat-title-updated as a global event regardless of chat ID', () => {
		const result = filterByChat(
			'chat-title-updated',
			{ type: 'chat-title-updated', chatId: 'chat-b', title: 'Hello' },
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes chat-project-path-updated as a global event regardless of chat ID', () => {
		const result = filterByChat(
			'chat-project-path-updated',
			{
				type: 'chat-project-path-updated',
				chatId: 'chat-b',
				projectPath: '/workspace/worktree',
				effectiveProjectKey: 'project',
				previousProjectPath: '/workspace/repo',
			},
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes chat-processing-updated as a global event regardless of chat ID', () => {
		const result = filterByChat(
			'chat-processing-updated',
			{ type: 'chat-processing-updated', chatId: 'chat-b', phase: null },
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes chat-operational-notice for a background chat so its handler can retain it', () => {
		const result = filterByChat(
			'chat-operational-notice',
			{
				type: 'chat-operational-notice',
				chatId: 'chat-b',
				noticeType: 'warning',
				content: 'background warning',
				timestamp: '2026-01-01T00:00:00.000Z',
			},
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes chat-execution-control-updated as a global event regardless of chat ID', () => {
		const result = filterByChat(
			'chat-execution-control-updated',
			{
				type: 'chat-execution-control-updated',
				chatId: 'chat-b',
				control: emptyChatExecutionControlState('server'),
			},
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes chat-session-created as a global event regardless of chat ID', () => {
		const result = filterByChat(
			'chat-session-created',
			{ type: 'chat-session-created', chatId: 'chat-b' },
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes chat-session-created when no active view chat exists', () => {
		const result = filterByChat(
			'chat-session-created',
			{ type: 'chat-session-created', chatId: 'chat-x' },
			{ selectedChatId: null, currentChatId: null },
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes chat-messages globally so background transcript state can update', () => {
		const result = filterByChat(
			'chat-messages',
			new ChatMessagesMessage('chat-b', 'view', [], 1, 1, []),
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('skips scoped events for non-matching chats', () => {
		const result = filterByChat(
			'agent-run-finished',
			{ type: 'agent-run-finished', chatId: 'chat-b' },
			ctx,
		);
		expect(result).toEqual({ action: 'skip' });
	});

	it('skips lifecycle events for non-matching chats', () => {
		const result = filterByChat(
			'agent-run-finished',
			{ type: 'agent-run-finished', chatId: 'chat-b' },
			ctx,
		);
		expect(result).toEqual({ action: 'skip' });
	});

	it('processes chat-list-refresh-requested as a global event regardless of chat ID', () => {
		const result = filterByChat(
			'chat-list-refresh-requested',
			{ type: 'chat-list-refresh-requested', chatId: 'chat-b', reason: 'archive-toggled' },
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('processes ws-fault as a global event without a chat ID', () => {
		const result = filterByChat('ws-fault', { type: 'ws-fault', error: 'socket failed' }, {
			selectedChatId: null,
			currentChatId: null,
		});

		expect(result).toEqual({ action: 'process' });
	});

	it('processes scoped events for the active chat', () => {
		const result = filterByChat(
			'agent-run-finished',
			{ type: 'agent-run-finished', chatId: 'chat-a' },
			ctx,
		);
		expect(result).toEqual({ action: 'process' });
	});

	it('skips scoped events with an empty chatId', () => {
		const result = filterByChat(
			'agent-run-finished',
			new AgentRunFinishedMessage(''),
			ctx,
		);
		expect(result).toEqual({ action: 'skip' });
	});

	it('skips scoped events when no active view chat exists', () => {
		const noActiveCtx = { selectedChatId: null, currentChatId: null };
		const result = filterByChat(
			'agent-run-finished',
			{ type: 'agent-run-finished', chatId: 'chat-x' },
			noActiveCtx,
		);
		expect(result).toEqual({ action: 'skip' });
	});

	it('handles message with non-string chatId gracefully', () => {
		const message = new AgentRunFinishedMessage('chat-a');
		Reflect.set(message, 'chatId', 12345);
		const result = filterByChat(
			'agent-run-finished',
			message,
			ctx,
		);
		expect(result).toEqual({ action: 'skip' });
	});

	it('falls back to currentChatId when selectedChatId is null', () => {
		const fallbackCtx = { selectedChatId: null, currentChatId: 'chat-b' };
		const result = filterByChat(
			'agent-run-finished',
			{ type: 'agent-run-finished', chatId: 'chat-b' },
			fallbackCtx,
		);
		expect(result).toEqual({ action: 'process' });
	});
});
