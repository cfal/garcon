import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';

vi.mock('$lib/api/chats', () => ({
	markChatsReadBatch: vi.fn(),
}));

import { createReadReceiptOutbox, ReadReceiptOutboxStore } from '../read-receipt-outbox.svelte';
import { ChatSessionsStore } from '../chat-sessions.svelte';
import { markChatsReadBatch } from '$lib/api/chats';
import type { ChatListEntry, ChatListResponse, MarkChatsReadResponse } from '$shared/chat-list';

const mockMarkBatch = vi.mocked(markChatsReadBatch);

function unreadChat(id: string, lastActivityAt: string | null): ChatListEntry {
	return {
		id,
		parentChatId: null,
		lineage: null,
		agentId: 'claude',
		agentOwnershipEpoch: 'epoch-a',
		model: 'opus',
		title: 'A',
		projectPath: '/p',
		orderGroup: 'normal',
		tags: [],
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		activity: { createdAt: null, lastActivityAt, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: true,
		activityStatus: null,
		canReloadFromNativeHistory: false,
	};
}

function createBrowserOutbox() {
	const sessions = new ChatSessionsStore({
		listChats: async () => ({
			sessions: [unreadChat('a', null)],
			total: 1,
			lastSelectedChatId: null,
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ['a'],
		}),
	});
	return createReadReceiptOutbox(sessions);
}

async function restoreOffline(sessions: ChatSessionsStore) {
	const log = vi.spyOn(console, 'error').mockImplementation(() => {});
	try {
		window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true }));
		await vi.advanceTimersByTimeAsync(30_000);
		window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
		await vi.advanceTimersByTimeAsync(3000);
		expect(sessions.chatListError).toBe('Offline');
	} finally {
		log.mockRestore();
	}
}

async function expectDebouncedBurst(outbox: ReadReceiptOutboxStore) {
	for (let i = 0; i < 8; i++) {
		outbox.enqueue('b', `2026-02-25T10:30:00.${i}00Z`);
		await vi.advanceTimersByTimeAsync(100);
	}
	await vi.advanceTimersByTimeAsync(1899);
	expect(mockMarkBatch).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(mockMarkBatch).toHaveBeenCalledExactlyOnceWith([
		{ chatId: 'b', lastReadAt: '2026-02-25T10:30:00.700Z' },
	]);
	expect(outbox.firstPendingAt).toBeNull();
}

function createTestStore() {
	const sessions = new ChatSessionsStore();
	const outbox = new ReadReceiptOutboxStore(sessions);
	return { sessions, outbox };
}

describe('ReadReceiptOutboxStore', () => {
	it.each(['resolve', 'reject'] as const)('does not revive a destroyed outbox after a late %s', async (settlement) => {
		const { outbox, sessions } = createTestStore();
		const patch = vi.spyOn(sessions, 'patchLastReadAt');
		const request = Promise.withResolvers<MarkChatsReadResponse>();
		mockMarkBatch.mockReturnValue(request.promise);
		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		const flush = outbox.flushNow();
		outbox.enqueue('b', '2026-02-25T11:00:00.000Z');
		const queuedFlush = outbox.flushNow();
		outbox.destroy();
		outbox.destroy();
		if (settlement === 'reject') request.reject(new Error('Lost reply'));
		else request.resolve({ success: true, results: [{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' }] });
		await flush;
		await queuedFlush;
		outbox.enqueue('c', '2026-02-25T12:00:00.000Z');
		await outbox.flushNow();
		await outbox.markChatsReadNow(['a']);
		await vi.advanceTimersByTimeAsync(30_000);
		expect(mockMarkBatch).toHaveBeenCalledTimes(1);
		expect(patch).not.toHaveBeenCalled();
		expect(outbox.pendingByChatId).toEqual({});
		expect(outbox.inFlight).toBe(false);
		expect(vi.getTimerCount()).toBe(0);
	});

	beforeEach(() => {
		vi.useFakeTimers();
		mockMarkBatch.mockReset();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it('cancels pending receipts on pagehide without sending a batch', async () => {
		const outbox = createBrowserOutbox();
		try {
			outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
			window.dispatchEvent(new Event('pagehide'));
			expect(outbox.debounceTimer).toBeNull();
			await vi.advanceTimersByTimeAsync(30_000);
			expect(mockMarkBatch).not.toHaveBeenCalled();
			expect(vi.getTimerCount()).toBe(0);
			expect(outbox.pendingByChatId).toEqual({});
		} finally {
			outbox.destroy();
		}
	});

	it('sends the latest receipt once after a transcript loads while suspended', async () => {
		const outbox = createBrowserOutbox();
		const load = Promise.withResolvers<string>();
		const receipt = { chatId: 'a', lastReadAt: '2026-02-25T11:00:00.000Z' };
		mockMarkBatch.mockResolvedValue({ success: true, results: [receipt] });
		try {
			const completion = load.promise.then((timestamp) => outbox.enqueue('a', timestamp));
			window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true }));
			load.resolve('2026-02-25T10:00:00.000Z');
			await completion;
			expect(outbox.firstPendingAt).toBe(Date.now());
			expect(outbox.debounceTimer).toBeNull();
			await vi.advanceTimersByTimeAsync(12_000);
			outbox.enqueue('a', receipt.lastReadAt);
			expect(outbox.pendingByChatId).toEqual({ a: receipt.lastReadAt });
			expect(outbox.debounceTimer).toBeNull();
			expect(mockMarkBatch).not.toHaveBeenCalled();

			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			await vi.advanceTimersByTimeAsync(30_000);
			expect(mockMarkBatch).toHaveBeenCalledExactlyOnceWith([receipt]);
			expect(outbox.pendingByChatId).toEqual({});
		} finally {
			outbox.destroy();
		}
	});

	it('keeps unseen background activity unread while fresh receipts bypass the restore wait', async () => {
		const refresh = Promise.withResolvers<ChatListResponse>();
		const sessions = new ChatSessionsStore({ listChats: () => refresh.promise });
		const outbox = createReadReceiptOutbox(sessions);
		const seen = '2026-02-25T10:00:00.000Z';
		const unseen = '2026-02-25T10:10:00.000Z';
		const restored = '2026-02-25T10:30:00.000Z';
		const other = unreadChat('b', seen);
		mockMarkBatch.mockImplementation(async (entries) => ({
			success: true,
			results: entries.map(({ chatId }) => ({ chatId, lastReadAt: new Date().toISOString() })),
		}));
		try {
			vi.setSystemTime(new Date(seen));
			sessions.upsertFromServer([unreadChat('a', seen), other]);
			sessions.setSelectedChatId('a');
			outbox.enqueue('a', seen);
			sessions.patchLastReadAt('a', seen);
			sessions.setSelectedChatId('b');
			window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true }));
			vi.setSystemTime(new Date(restored));
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			await vi.advanceTimersByTimeAsync(3000);
			expect(mockMarkBatch).not.toHaveBeenCalled();
			await outbox.markChatsReadNow(['b']);
			expect(mockMarkBatch).toHaveBeenCalledExactlyOnceWith([{ chatId: 'b', lastReadAt: seen }]);

			refresh.resolve({
				sessions: [unreadChat('a', unseen), other],
				total: 2,
				lastSelectedChatId: 'b',
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ['a', 'b'],
			});
			await vi.advanceTimersByTimeAsync(30_000);
			expect(sessions.byId.a.lastActivityAt).toBe(unseen);
			expect(sessions.byId.a.isUnread).toBe(true);
			expect(mockMarkBatch).toHaveBeenCalledTimes(1);
			expect(outbox.pendingByChatId).toEqual({});
		} finally {
			outbox.destroy();
		}
	});

	it('releases only unchanged receipts on the next successful refresh after a failed restore', async () => {
		const seen = '2026-02-25T10:00:00.000Z';
		const newer = '2026-02-25T10:10:00.000Z';
		const receipt = { chatId: 'a', lastReadAt: seen };
		const listChats = vi.fn<() => Promise<ChatListResponse>>()
			.mockRejectedValueOnce(new Error('Offline'))
			.mockResolvedValue({
				sessions: [unreadChat('a', seen), unreadChat('b', newer)],
				total: 2,
				lastSelectedChatId: null,
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ['a', 'b'],
			});
		const sessions = new ChatSessionsStore({ listChats });
		const outbox = createReadReceiptOutbox(sessions);
		mockMarkBatch.mockResolvedValue({ success: true, results: [receipt] });
		try {
			sessions.upsertFromServer([unreadChat('a', seen), unreadChat('b', seen)]);
			for (const id of ['a', 'b']) {
				outbox.enqueue(id, seen);
				sessions.patchLastReadAt(id, seen);
			}
			await restoreOffline(sessions);
			expect(mockMarkBatch).not.toHaveBeenCalled();
			await sessions.quietRefreshChats();
			await vi.advanceTimersByTimeAsync(30_000);
			expect(mockMarkBatch).toHaveBeenCalledExactlyOnceWith([receipt]);
			expect(sessions.byId.b.isUnread).toBe(true);
			expect(outbox.pendingByChatId).toEqual({});
		} finally {
			outbox.destroy();
		}
	});

	it('ignores an earlier restore fetch and cancels the current listener on destruction', async () => {
		const first = Promise.withResolvers<ChatListResponse>();
		const second = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn().mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
		const outbox = createReadReceiptOutbox(new ChatSessionsStore({ listChats }));
		const seen = '2026-02-25T10:00:00.000Z';
		const response: ChatListResponse = {
			sessions: [unreadChat('a', seen)],
			total: 1,
			lastSelectedChatId: null,
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ['a'],
		};
		try {
			outbox.enqueue('a', seen);
			for (let i = 0; i < 2; i++) {
				window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true }));
				window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			}
			first.resolve(response);
			await vi.advanceTimersByTimeAsync(3000);
			expect(listChats).toHaveBeenCalledTimes(2);
			expect(mockMarkBatch).not.toHaveBeenCalled();
			outbox.destroy();
			second.resolve(response);
			await vi.advanceTimersByTimeAsync(3000);
			expect(mockMarkBatch).not.toHaveBeenCalled();
			expect(outbox.debounceTimer).toBeNull();
		} finally {
			outbox.destroy();
		}
	});

	it('prunes a deleted chat on restore without accelerating reads for another chat', async () => {
		const seen = '2026-02-25T10:00:00.000Z';
		const other = unreadChat('b', seen);
		const sessions = new ChatSessionsStore({
			listChats: async () => ({
				sessions: [other],
				total: 1,
				lastSelectedChatId: 'b',
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ['b'],
			}),
		});
		sessions.upsertFromServer([unreadChat('a', seen), other]);
		const outbox = createReadReceiptOutbox(sessions);
		mockMarkBatch.mockImplementation(async (entries) => ({
			success: true,
			results: entries.filter(({ chatId }) => chatId === 'b'),
		}));
		try {
			outbox.enqueue('a', seen);
			window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true }));
			await vi.advanceTimersByTimeAsync(30_000);
			expect(mockMarkBatch).not.toHaveBeenCalled();
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			await vi.advanceTimersByTimeAsync(12_000);
			expect(sessions.byId.a).toBeUndefined();
			await expectDebouncedBurst(outbox);
			expect(outbox.pendingByChatId).toEqual({});
		} finally {
			outbox.destroy();
		}
	});

	it('debounces fresh updates independently of an expired held receipt', async () => {
		const sessions = new ChatSessionsStore({ listChats: vi.fn().mockRejectedValue(new Error('Offline')) });
		const outbox = createReadReceiptOutbox(sessions);
		mockMarkBatch.mockImplementation(async (entries) => ({ success: true, results: entries }));
		try {
			outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
			await restoreOffline(sessions);
			await expectDebouncedBurst(outbox);
			expect(outbox.pendingByChatId).toEqual({ a: '2026-02-25T10:00:00.000Z' });
		} finally {
			outbox.destroy();
		}
	});

	it('holds a receipt after a failed refresh until a newer read supersedes it', async () => {
		const sessions = new ChatSessionsStore({ listChats: vi.fn().mockRejectedValue(new Error('Offline')) });
		const outbox = createReadReceiptOutbox(sessions);
		const receipt = { chatId: 'a', lastReadAt: '2026-02-25T11:00:00.000Z' };
		mockMarkBatch.mockResolvedValue({ success: true, results: [receipt] });
		try {
			outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
			await restoreOffline(sessions);
			await outbox.flushNow();
			expect(mockMarkBatch).not.toHaveBeenCalled();
			outbox.enqueue('a', receipt.lastReadAt);
			await outbox.flushNow();
			expect(mockMarkBatch).toHaveBeenCalledExactlyOnceWith([receipt]);
		} finally {
			outbox.destroy();
		}
	});

	it('drops stale receipts even on an explicit flush', async () => {
		const { sessions, outbox } = createTestStore();
		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		sessions.upsertFromServer([unreadChat('a', '2026-02-25T10:10:00.000Z')]);
		await outbox.flushNow();
		expect(mockMarkBatch).not.toHaveBeenCalled();
		expect(outbox.pendingByChatId).toEqual({});
	});

	it('pauses retries in the back/forward cache and resumes on restore', async () => {
		const outbox = createBrowserOutbox();
		const lastReadAt = '2026-02-25T10:00:00.000Z';
		mockMarkBatch.mockRejectedValueOnce(new Error('Offline')).mockResolvedValueOnce({
			success: true,
			results: [{ chatId: 'a', lastReadAt }],
		});
		try {
			outbox.enqueue('a', lastReadAt);
			document.dispatchEvent(new Event('visibilitychange'));
			await vi.advanceTimersByTimeAsync(2000);
			expect(mockMarkBatch).toHaveBeenCalledTimes(1);
			window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true }));
			expect(outbox.retryTimer).toBeNull();
			await vi.advanceTimersByTimeAsync(30_000);
			expect(mockMarkBatch).toHaveBeenCalledTimes(1);
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			await vi.advanceTimersByTimeAsync(2000);
			expect(mockMarkBatch).toHaveBeenCalledTimes(2);
			expect(outbox.pendingByChatId).toEqual({});
		} finally {
			outbox.destroy();
		}
	});

	it('merges timestamps via max per chatId', () => {
		const { outbox } = createTestStore();

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		outbox.enqueue('a', '2026-02-25T12:00:00.000Z');
		outbox.enqueue('a', '2026-02-25T11:00:00.000Z');

		expect(outbox.pendingByChatId['a']).toBe('2026-02-25T12:00:00.000Z');
	});

	it('debounces at least 2s before flush', async () => {
		const { outbox } = createTestStore();
		mockMarkBatch.mockResolvedValue({ success: true, results: [] });

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');

		await vi.advanceTimersByTimeAsync(1000);
		expect(mockMarkBatch).not.toHaveBeenCalled();

		await vi.advanceTimersByTimeAsync(1000);
		expect(mockMarkBatch).toHaveBeenCalledTimes(1);
	});

	it('maxWait forces flush at 10s even with continuous enqueues', async () => {
		const { outbox } = createTestStore();
		mockMarkBatch.mockResolvedValue({ success: true, results: [] });

		for (let i = 0; i < 10; i++) {
			outbox.enqueue('a', `2026-02-25T10:0${i}:00.000Z`);
			await vi.advanceTimersByTimeAsync(1500);
		}

		expect(mockMarkBatch).toHaveBeenCalled();
	});

	it('flushNow bypasses debounce', async () => {
		const { outbox } = createTestStore();
		mockMarkBatch.mockResolvedValue({
			success: true,
			results: [{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' }],
		});

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		await outbox.flushNow();

		expect(mockMarkBatch).toHaveBeenCalledTimes(1);
	});

	it('flushes pending receipts that arrive while a batch is already in flight', async () => {
		const { outbox } = createTestStore();
		let resolveFirstBatch:
			| ((value: MarkChatsReadResponse) => void)
			| undefined;

		mockMarkBatch.mockImplementationOnce(
			() =>
				new Promise((resolve) => {
					resolveFirstBatch = resolve;
				}),
		);
		mockMarkBatch.mockResolvedValueOnce({
			success: true,
			results: [{ chatId: 'b', lastReadAt: '2026-02-25T11:00:00.000Z' }],
		});

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		const firstFlush = outbox.flushNow();
		await Promise.resolve();

		outbox.enqueue('b', '2026-02-25T11:00:00.000Z');
		const secondFlush = outbox.flushNow();

		expect(mockMarkBatch).toHaveBeenCalledTimes(1);

		if (!resolveFirstBatch) {
			throw new Error('First batch did not start');
		}

		resolveFirstBatch({
			success: true,
			results: [{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' }],
		});

		await firstFlush;
		await secondFlush;

		expect(mockMarkBatch).toHaveBeenCalledTimes(2);
		expect(mockMarkBatch.mock.calls[1]?.[0]).toEqual([
			{ chatId: 'b', lastReadAt: '2026-02-25T11:00:00.000Z' },
		]);
		expect(outbox.pendingByChatId['b']).toBeUndefined();
	});

	it('acknowledged entries cleared after success', async () => {
		const { outbox, sessions } = createTestStore();

		sessions.upsertFromServer([unreadChat('a', null)]);

		mockMarkBatch.mockResolvedValue({
			success: true,
			results: [{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' }],
		});

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		await outbox.flushNow();

		expect(outbox.pendingByChatId['a']).toBeUndefined();
		expect(sessions.byId['a']?.isUnread).toBe(false);
	});

	it('marks visible unread chats read immediately and skips already-read chats', async () => {
		const { outbox, sessions } = createTestStore();

		sessions.upsertFromServer([
			{
				id: 'a',
				parentChatId: null,
				lineage: null,
				agentId: 'claude',
				agentOwnershipEpoch: 'epoch-a',
				model: 'opus',
				title: 'Unread',
				projectPath: '/p',
				orderGroup: 'normal',
				tags: [],
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
				activity: {
					createdAt: null,
					lastActivityAt: '2026-02-25T12:00:00.000Z',
					lastReadAt: null,
				},
				preview: { lastMessage: '' },
				isPinned: false,
				isArchived: false,
				isActive: false,
				isProcessing: false,
				processingPhase: null,
				isUnread: true,
				activityStatus: null,
				canReloadFromNativeHistory: false,
			},
			{
				id: 'b',
				parentChatId: null,
				lineage: null,
				agentId: 'claude',
				agentOwnershipEpoch: 'epoch-b',
				model: 'opus',
				title: 'Read',
				projectPath: '/p',
				orderGroup: 'normal',
				tags: [],
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
				activity: {
					createdAt: null,
					lastActivityAt: '2026-02-25T12:00:00.000Z',
					lastReadAt: '2026-02-25T12:00:00.000Z',
				},
				preview: { lastMessage: '' },
				isPinned: false,
				isArchived: false,
				isActive: false,
				isProcessing: false,
				processingPhase: null,
				isUnread: false,
				activityStatus: null,
				canReloadFromNativeHistory: false,
			},
		]);

		mockMarkBatch.mockResolvedValue({
			success: true,
			results: [{ chatId: 'a', lastReadAt: '2026-02-25T12:00:00.000Z' }],
		});

		await outbox.markChatsReadNow(['a', 'b', 'missing']);

		expect(mockMarkBatch).toHaveBeenCalledWith([
			{ chatId: 'a', lastReadAt: '2026-02-25T12:00:00.000Z' },
		]);
		expect(sessions.byId['a']?.isUnread).toBe(false);
		expect(sessions.byId['a']?.lastReadAt).toBe('2026-02-25T12:00:00.000Z');
		expect(sessions.byId['b']?.lastReadAt).toBe('2026-02-25T12:00:00.000Z');
	});

	it('retries with backoff on failure', async () => {
		const { outbox } = createTestStore();
		mockMarkBatch.mockRejectedValue(new Error('Network error'));

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		await outbox.flushNow();

		expect(outbox.pendingByChatId['a']).toBe('2026-02-25T10:00:00.000Z');
		expect(outbox.retryIndex).toBe(1);

		mockMarkBatch.mockResolvedValue({
			success: true,
			results: [{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' }],
		});

		await vi.advanceTimersByTimeAsync(2000);
		expect(mockMarkBatch).toHaveBeenCalledTimes(2);
	});

	it('keeps the retry backoff scheduled when new receipts enqueue during the retry window', async () => {
		const { outbox } = createTestStore();
		mockMarkBatch.mockRejectedValueOnce(new Error('Network error')).mockResolvedValueOnce({
			success: true,
			results: [
				{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' },
				{ chatId: 'b', lastReadAt: '2026-02-25T10:00:01.000Z' },
			],
		});

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		await outbox.flushNow();

		expect(outbox.retryIndex).toBe(1);
		expect(mockMarkBatch).toHaveBeenCalledTimes(1);

		await vi.advanceTimersByTimeAsync(1000);
		outbox.enqueue('b', '2026-02-25T10:00:01.000Z');

		expect(outbox.retryIndex).toBe(1);

		await vi.advanceTimersByTimeAsync(1000);

		expect(mockMarkBatch).toHaveBeenCalledTimes(2);
		expect(mockMarkBatch.mock.calls[1]?.[0]).toEqual([
			{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' },
			{ chatId: 'b', lastReadAt: '2026-02-25T10:00:01.000Z' },
		]);
		expect(outbox.retryIndex).toBe(0);
		expect(outbox.pendingByChatId).toEqual({});

		await vi.advanceTimersByTimeAsync(1000);
		expect(mockMarkBatch).toHaveBeenCalledTimes(2);
	});

	it('cancels a scheduled retry when flushNow supersedes backoff', async () => {
		const { outbox } = createTestStore();
		mockMarkBatch.mockRejectedValueOnce(new Error('Network error')).mockResolvedValueOnce({
			success: true,
			results: [{ chatId: 'a', lastReadAt: '2026-02-25T10:00:00.000Z' }],
		});

		outbox.enqueue('a', '2026-02-25T10:00:00.000Z');
		await outbox.flushNow();

		expect(outbox.retryIndex).toBe(1);

		await outbox.flushNow();
		await vi.advanceTimersByTimeAsync(2000);

		expect(mockMarkBatch).toHaveBeenCalledTimes(2);
		expect(outbox.retryIndex).toBe(0);
		expect(outbox.pendingByChatId).toEqual({});
	});
});
