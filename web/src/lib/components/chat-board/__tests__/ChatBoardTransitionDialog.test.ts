import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ChatBoard } from '$shared/chat-boards';
import type { TransitionChatTagsRequest } from '$shared/chat-tag-mutations';
import type { ChatBoardApi } from '$lib/api/chat-boards';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import { ChatTagMutationBlockedError } from '$lib/chat/sessions/chat-tag-mutation-result.js';
import { ChatBoardController } from '$lib/chat-board/catalog/chat-board-controller.svelte';
import { ChatBoardInvalidationHub } from '$lib/chat-board/catalog/chat-board-invalidation-hub';
import ChatBoardTransitionDialog from '../ChatBoardTransitionDialog.svelte';

const source = {
	id: '22222222-2222-4222-8222-222222222222',
	name: 'Ready',
	match: 'all' as const,
	tags: ['ready'],
};
const target = {
	id: '33333333-3333-4333-8333-333333333333',
	name: 'Review',
	match: 'any' as const,
	tags: ['needs-design', 'review'],
};
const board: ChatBoard = {
	id: '11111111-1111-4111-8111-111111111111',
	name: 'Delivery',
	columns: [source, target],
};

function chat(): ChatSessionRecord {
	return {
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		projectPath: '/workspace',
		orderGroup: 'normal',
		title: 'Refine authentication',
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		isUnread: false,
		status: 'running',
		agentOwnershipEpoch: null,
		tags: ['context', 'ready'],
	};
}

async function controller(selectedBoard: ChatBoard = board) {
	const api = {
		load: vi.fn(async () => ({ revision: 4, boards: [selectedBoard] })),
		create: vi.fn(),
		update: vi.fn(),
		remove: vi.fn(),
		reorder: vi.fn(),
	} satisfies ChatBoardApi;
	const value = new ChatBoardController({
		api,
		invalidations: new ChatBoardInvalidationHub(),
		preferences: {
			get selectedBoardId() {
				return selectedBoard.id;
			},
			setSelectedBoardId() {},
			get itemLayout() {
				return 'compact' as const;
			},
			setItemLayout() {},
			getActiveColumnId() {
				return source.id;
			},
			setActiveColumnId() {},
			pruneActiveColumns() {},
		},
	});
	await value.refresh(true);
	return value;
}

afterEach(() => cleanup());

describe('ChatBoardTransitionDialog', () => {
	it('requires an explicit ANY selection and mutates only after confirmation', async () => {
		const transition = vi.fn(async (_request: TransitionChatTagsRequest) => ({
			success: true as const,
			chatId: 'chat-1',
			tags: ['context', 'review'],
			addedTags: ['review'],
			removedTags: ['ready'],
		}));
		const sessions = new ChatSessionsStore({
			transitionChatTags: transition,
			listChats: async () => ({
					sessions: [],
					lastSelectedChatId: null,
					total: 0,
					workflowRuns: [],
					workflowRunsAvailable: true,
					sidebarOrder: [],
				}),
		});
		sessions.byId = { 'chat-1': chat() };
		sessions.order = ['chat-1'];
		const onApplied = vi.fn();
		render(ChatBoardTransitionDialog, {
			open: true,
			controller: await controller(),
			sessions,
			board,
			occurrence: { key: `${source.id}:chat-1`, columnId: source.id, chat: chat() },
			onClose: vi.fn(),
			onApplied,
		});

		const apply = screen.getByRole('button', { name: 'Apply tag changes' });
		expect(apply.hasAttribute('disabled')).toBe(true);
		expect(transition).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('checkbox', { name: 'review' }));
		expect(apply.hasAttribute('disabled')).toBe(false);
		expect(screen.getAllByText('ready')).toHaveLength(2);
		await fireEvent.click(apply);

		await waitFor(() =>
			expect(onApplied).toHaveBeenCalledWith('chat-1', {
				kind: 'column',
				columnId: target.id,
				selectedTargetTags: ['review'],
			}),
		);
		expect(transition).toHaveBeenCalledWith({
			chatId: 'chat-1',
			boardId: board.id,
			sourceColumnId: source.id,
			target: {
				kind: 'column',
				columnId: target.id,
				selectedTargetTags: ['review'],
			},
			expectedCatalogRevision: 4,
			expectedTags: ['context', 'ready'],
		});
	});

	it('offers None explicitly on a one-column board and preserves unrelated tags', async () => {
		const sourceOnlyBoard = { ...board, columns: [source] };
		const transition = vi.fn(async (_request: TransitionChatTagsRequest) => ({
			success: true as const,
			chatId: 'chat-1',
			tags: ['context'],
			addedTags: [],
			removedTags: ['ready'],
		}));
		const sessions = new ChatSessionsStore({ transitionChatTags: transition });
		sessions.byId = { 'chat-1': chat() };
		sessions.order = ['chat-1'];
		const onApplied = vi.fn();
		render(ChatBoardTransitionDialog, {
			open: true,
			controller: await controller(sourceOnlyBoard),
			sessions,
			board: sourceOnlyBoard,
			occurrence: { key: `${source.id}:chat-1`, columnId: source.id, chat: chat() },
			onClose: vi.fn(),
			onApplied,
		});

		const destination = screen.getByRole('combobox', { name: 'Choose a destination' });
		const apply = screen.getByRole('button', { name: 'Apply tag changes' });
		expect((destination as HTMLSelectElement).value).toBe('');
		expect(apply.hasAttribute('disabled')).toBe(true);
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.getByText('Choose an action', { selector: 'p' })).toBeTruthy();

		await fireEvent.change(destination, { target: { value: 'none' } });
		expect(
			screen.getByText(
				'None applies no destination tags. Tags unrelated to the source column remain.',
			),
		).toBeTruthy();
		expect(apply.hasAttribute('disabled')).toBe(false);
		await fireEvent.click(apply);

		const expectedTarget = { kind: 'none' as const };
		await waitFor(() => expect(onApplied).toHaveBeenCalledWith('chat-1', expectedTarget));
		expect(transition).toHaveBeenCalledWith({
			chatId: 'chat-1',
			boardId: board.id,
			sourceColumnId: source.id,
			target: expectedTarget,
			expectedCatalogRevision: 4,
			expectedTags: ['context', 'ready'],
		});
	});

	it('keeps an explicit None target while reviewing newer tags', async () => {
		const transition = vi.fn(async (_request: TransitionChatTagsRequest) => ({
			success: true as const,
			chatId: 'chat-1',
			tags: ['context', 'extra'],
			addedTags: [],
			removedTags: ['ready'],
		}));
		const sessions = new ChatSessionsStore({ transitionChatTags: transition });
		sessions.byId = { 'chat-1': chat() };
		sessions.order = ['chat-1'];
		render(ChatBoardTransitionDialog, {
			open: true,
			controller: await controller(),
			sessions,
			board,
			occurrence: { key: `${source.id}:chat-1`, columnId: source.id, chat: chat() },
			onClose: vi.fn(),
			onApplied: vi.fn(),
		});

		const destination = screen.getByRole('combobox', { name: 'Choose a destination' });
		await fireEvent.change(destination, { target: { value: 'none' } });
		sessions.patchChat('chat-1', { tags: ['context', 'extra', 'ready'] });
		await fireEvent.click(await screen.findByRole('button', { name: 'Review latest changes' }));
		expect((destination as HTMLSelectElement).value).toBe('none');
		await fireEvent.click(screen.getByRole('button', { name: 'Apply tag changes' }));

		await waitFor(() => expect(transition).toHaveBeenCalledOnce());
		expect(transition.mock.calls[0]?.[0]).toMatchObject({
			target: { kind: 'none' },
			expectedTags: ['context', 'extra', 'ready'],
		});
	});

	it('preserves its opening baseline until the user reviews newer tags', async () => {
		const transition = vi.fn(async (_request: TransitionChatTagsRequest) => ({
			success: true as const,
			chatId: 'chat-1',
			tags: ['context', 'extra', 'review'],
			addedTags: ['review'],
			removedTags: ['ready'],
		}));
		const sessions = new ChatSessionsStore({
			transitionChatTags: transition,
			listChats: async () => ({
					sessions: [],
					lastSelectedChatId: null,
					total: 0,
					workflowRuns: [],
					workflowRunsAvailable: true,
					sidebarOrder: [],
				}),
		});
		sessions.byId = { 'chat-1': chat() };
		sessions.order = ['chat-1'];
		render(ChatBoardTransitionDialog, {
			open: true,
			controller: await controller(),
			sessions,
			board,
			occurrence: { key: `${source.id}:chat-1`, columnId: source.id, chat: chat() },
			onClose: vi.fn(),
			onApplied: vi.fn(),
		});

		sessions.patchChat('chat-1', { tags: ['context', 'extra', 'ready'] });
		await waitFor(() =>
			expect(
				screen.getByText('Tags or columns changed. Review the latest state before applying.'),
			).toBeTruthy(),
		);
		expect(screen.getByRole('button', { name: 'Apply tag changes' }).hasAttribute('disabled')).toBe(
			true,
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Review latest changes' }));
		await fireEvent.click(screen.getByRole('checkbox', { name: 'review' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Apply tag changes' }));

		await waitFor(() => expect(transition).toHaveBeenCalledOnce());
		expect(transition.mock.calls[0]?.[0]).toMatchObject({
			expectedCatalogRevision: 4,
			expectedTags: ['context', 'extra', 'ready'],
			target: { selectedTargetTags: ['review'] },
		});
	});

	it('reports when reconciliation blocks submission before dispatch', async () => {
		const sessions = new ChatSessionsStore({
			transitionChatTags: vi
				.fn()
				.mockRejectedValue(new ChatTagMutationBlockedError('committed-refresh')),
		});
		sessions.byId = { 'chat-1': chat() };
		sessions.order = ['chat-1'];
		render(ChatBoardTransitionDialog, {
			open: true,
			controller: await controller(),
			sessions,
			board,
			occurrence: { key: `${source.id}:chat-1`, columnId: source.id, chat: chat() },
			onClose: vi.fn(),
			onApplied: vi.fn(),
		});

		await fireEvent.click(screen.getByRole('checkbox', { name: 'review' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Apply tag changes' }));

		expect(
			await screen.findByText(
				'This tag change was not submitted because an earlier tag change still needs attention. Refresh or confirm the saved tags before trying again.',
			),
		).toBeTruthy();
	});
});
