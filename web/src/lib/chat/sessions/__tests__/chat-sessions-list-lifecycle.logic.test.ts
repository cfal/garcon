import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ChatListEntry, ChatListResponse } from '$shared/chat-list';
import type { SetChatOrderStateResponse } from '$shared/chat-order-contracts';
import { ApiError } from '$lib/api/client.js';
import {
	CHAT_LIST_RETRY_DELAYS_MS,
	COLD_START_SOCKET_WAIT_MS,
} from '../chat-list-fetch-coordinator.js';
import type { listChats as listChatsApi } from '$lib/api/chats.js';
import { ChatSessionsStore } from '../chat-sessions.svelte.js';
import { chatListResponse } from './chat-list-fixtures.js';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';

function chat(id: string, overrides: Partial<ChatListEntry> = {}): ChatListEntry {
	return {
		id,
		parentChatId: null,
		lineage: null,
		agentId: 'claude',
		agentOwnershipEpoch: 'epoch-1',
		model: 'synthetic-model',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		title: `Synthetic ${id}`,
		projectPath: '/synthetic',
		orderGroup: 'normal',
		tags: [],
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		isUnread: false,
		...overrides,
	};
}

function archiveState(chatId: string): SetChatOrderStateResponse {
	return {
		success: true,
		chatId,
		isArchived: true,
		isPinned: false,
		orderGroup: 'archived',
		changed: true,
	};
}

async function flushMicrotasks(): Promise<void> {
	for (let index = 0; index < 20; index += 1) await Promise.resolve();
}

describe('ChatSessionsStore combined list lifecycle', () => {
	afterEach(() => {
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	it('publishes chats, runs, and mixed order before notifying refresh listeners', async () => {
		const runs = [
			workflowSidebarRun('run-archived', { isArchived: true }),
			workflowSidebarRun('run-open'),
		];
		const response = chatListResponse({
			sessions: [chat('chat-b'), chat('chat-a')],
			workflowRuns: runs,
			sidebarOrder: ['run-archived', 'chat-a', 'run-open', 'chat-b'],
		});
		const store = new ChatSessionsStore({ listChats: async () => response });
		let started = 0;
		let published: {
			generation: number;
			chats: readonly string[];
			runs: readonly string[];
			order: readonly string[];
			status: string;
			runsAvailable: boolean;
		} | null = null;
		store.onChatListFetchStart((generation) => {
			started = generation;
		});
		store.onChatListRefresh((generation) => {
			published = {
				generation,
				chats: store.order,
				runs: store.workflowRuns.map((run) => run.runId),
				order: store.sidebarOrder,
				status: store.chatListStatus,
				runsAvailable: store.workflowRunsAvailable,
			};
		});

		await store.refreshChats();

		expect(started).toBe(1);
		expect(published).toEqual({
			generation: 1,
			chats: ['chat-b', 'chat-a'],
			runs: ['run-archived', 'run-open'],
			order: ['run-archived', 'chat-a', 'run-open', 'chat-b'],
			status: 'ready',
			runsAvailable: true,
		});
		expect(store.workflowRuns).toBe(runs);
	});

	it('keeps the runs-unavailable flag beside an empty run roster until a list reports runs again', async () => {
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(
				chatListResponse({ sessions: [chat('chat-a')], workflowRunsAvailable: false }),
			)
			.mockRejectedValueOnce(new Error('Offline'))
			.mockResolvedValueOnce(
				chatListResponse({
					sessions: [chat('chat-a')],
					workflowRuns: [workflowSidebarRun('run-a')],
				}),
			);
		const store = new ChatSessionsStore({ listChats });
		expect(store.workflowRunsAvailable).toBe(true);
		let published: boolean | null = null;
		store.onChatListRefresh(() => {
			published = store.workflowRunsAvailable;
		});

		await store.refreshChats();
		expect(store.workflowRunsAvailable).toBe(false);
		expect(published).toBe(false);
		expect(store.workflowRuns).toEqual([]);
		expect(store.sidebarOrder).toEqual(['chat-a']);
		expect(store.chatListStatus).toBe('ready');

		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		await store.quietRefreshChats();
		expect(store.workflowRunsAvailable).toBe(false);

		await store.quietRefreshChats();
		expect(store.workflowRunsAvailable).toBe(true);
		expect(published).toBe(true);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-a']);

		store.setOwner(null);
		expect(store.workflowRunsAvailable).toBe(true);
	});

	it('keeps the last good combined roster when a quiet refresh fails', async () => {
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(
				chatListResponse({
					sessions: [chat('chat-a')],
					workflowRuns: [workflowSidebarRun('run-a')],
					sidebarOrder: ['run-a', 'chat-a'],
				}),
			)
			.mockRejectedValueOnce(new Error('Offline'));
		const store = new ChatSessionsStore({ listChats });
		await store.refreshChats();
		const previousRuns = store.workflowRuns;
		const previousOrder = store.sidebarOrder;
		const log = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		try {
			await store.quietRefreshChats();
		} finally {
			log.mockRestore();
		}

		expect(store.workflowRuns).toBe(previousRuns);
		expect(store.sidebarOrder).toEqual(previousOrder);
		expect(store.order).toEqual(['chat-a']);
		expect(store.chatListStatus).toBe('ready');
		expect(store.chatListError).toBe('Offline');
	});

	it('does not fetch on first owner initialization and fences a late previous-owner reply', async () => {
		const first = Promise.withResolvers<ChatListResponse>();
		const replacement = Promise.withResolvers<ChatListResponse>();
		const calls: { signal: AbortSignal | null | undefined }[] = [];
		const listChats = vi.fn<typeof listChatsApi>((options) => {
			calls.push({ signal: options?.signal });
			return calls.length === 1 ? first.promise : replacement.promise;
		});
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		expect(listChats).not.toHaveBeenCalled();
		const initial = store.refreshChats();
		expect(listChats).toHaveBeenCalledOnce();

		store.setOwner('owner-b');
		expect(store.isLoadingChats).toBe(true);
		expect(calls[0].signal?.aborted).toBe(true);
		expect(store.workflowRuns).toEqual([]);
		expect(store.sidebarOrder).toEqual([]);
		expect(store.order).toEqual([]);
		first.resolve(
			chatListResponse({
				sessions: [chat('chat-old')],
				workflowRuns: [workflowSidebarRun('run-old')],
			}),
		);
		await flushMicrotasks();
		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.workflowRuns).toEqual([]);
		replacement.resolve(
			chatListResponse({
				sessions: [chat('chat-new')],
				workflowRuns: [workflowSidebarRun('run-new')],
				sidebarOrder: ['run-new', 'chat-new'],
			}),
		);
		await initial;

		expect(store.order).toEqual(['chat-new']);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-new']);
		expect(store.sidebarOrder).toEqual(['run-new', 'chat-new']);
	});

	it('retains the last good roster across transient owner suspension without accepting its stale read', async () => {
		const pending = Promise.withResolvers<ChatListResponse>();
		const recovered = Promise.withResolvers<ChatListResponse>();
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(
				chatListResponse({
					sessions: [chat('chat-a')],
					workflowRuns: [workflowSidebarRun('run-a')],
					sidebarOrder: ['chat-a', 'run-a'],
				}),
			)
			.mockReturnValueOnce(pending.promise)
			.mockReturnValueOnce(recovered.promise);
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		await store.refreshChats();
		const previousRuns = store.workflowRuns;
		const previousOrder = store.sidebarOrder;
		const refreshing = store.quietRefreshChats();

		store.setOwner('owner-a', { active: false });
		expect(store.workflowRuns).toBe(previousRuns);
		expect(store.sidebarOrder).toEqual(previousOrder);
		expect(store.chatListStatus).toBe('ready');
		pending.resolve(
			chatListResponse({
				sessions: [chat('chat-stale')],
				workflowRuns: [workflowSidebarRun('run-stale')],
			}),
		);
		await refreshing;
		expect(store.order).toEqual(['chat-a']);
		expect(store.workflowRuns).toBe(previousRuns);
		expect(listChats).toHaveBeenCalledTimes(2);

		store.setOwner('owner-a', { active: true });
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledTimes(3));
		recovered.resolve(
			chatListResponse({
				sessions: [chat('chat-recovered')],
				workflowRuns: [workflowSidebarRun('run-recovered')],
			}),
		);
		await flushMicrotasks();
		expect(store.order).toEqual(['chat-recovered']);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-recovered']);
	});

	it.each(['success', 'failure'] as const)(
		'ignores a late reconnect %s and refreshes the current connection',
		async (outcome) => {
			const pending = Promise.withResolvers<ChatListResponse>();
			const recovered = Promise.withResolvers<ChatListResponse>();
			const listChats = vi
				.fn()
				.mockResolvedValueOnce(
					chatListResponse({
						sessions: [chat('chat-a')],
						workflowRuns: [workflowSidebarRun('run-a')],
					}),
				)
				.mockReturnValueOnce(pending.promise)
				.mockReturnValueOnce(recovered.promise);
			const store = new ChatSessionsStore({ listChats });
			store.setOwner('owner-a');
			store.setConnected(true);
			await store.refreshChats();
			const previousRuns = store.workflowRuns;
			const refreshing = store.quietRefreshChats();

			store.setConnected(false);
			if (outcome === 'success') {
				pending.resolve(
					chatListResponse({
						sessions: [chat('chat-stale')],
						workflowRuns: [workflowSidebarRun('run-stale')],
					}),
				);
			} else {
				pending.reject(new ApiError(400, 'Stale failure'));
			}
			await refreshing;
			await flushMicrotasks();
			expect(store.workflowRuns).toBe(previousRuns);
			expect(store.order).toEqual(['chat-a']);
			expect(store.chatListError).toBeNull();

			store.setConnected(true);
			const recovering = store.refreshAfterReconnect();
			recovered.resolve(
				chatListResponse({
					sessions: [chat('chat-recovered')],
					workflowRuns: [workflowSidebarRun('run-recovered')],
				}),
			);
			await recovering;
			expect(store.order).toEqual(['chat-recovered']);
			expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-recovered']);
		},
	);

	it('clears and shows loading for a confirmed controller replacement while fencing the old reply', async () => {
		const pending = Promise.withResolvers<ChatListResponse>();
		const replacement = Promise.withResolvers<ChatListResponse>();
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({ workflowRuns: [workflowSidebarRun('run-a')] }))
			.mockReturnValueOnce(pending.promise)
			.mockReturnValueOnce(replacement.promise);
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		store.confirmController('server-a');
		await store.refreshChats();
		const refreshing = store.quietRefreshChats();

		store.confirmController('server-b');
		const reloading = store.refreshAfterReconnect();
		expect(store.workflowRuns).toEqual([]);
		expect(store.isLoadingChats).toBe(true);
		pending.resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-stale')] }));
		await refreshing;
		expect(store.workflowRuns).toEqual([]);
		replacement.resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-b')] }));
		await reloading;
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-b']);
		store.confirmController('server-b');
		expect(listChats).toHaveBeenCalledTimes(3);
	});

	it('keeps only a display fallback for the selected chat during controller replacement', async () => {
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({
				sessions: [chat('chat-a', { projectPath: '/stale', preview: { lastMessage: 'stale preview' } })],
			}))
			.mockResolvedValueOnce(chatListResponse({
				sessions: [chat('chat-a', { projectPath: '/fresh', preview: { lastMessage: '' } })],
			}));
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		store.confirmController('server-a');
		await store.refreshChats();
		store.setSelectedChatId('chat-a');

		store.confirmController('server-b');
		expect(store.selectedChatId).toBe('chat-a');
		expect(store.selectedChat).toBeNull();
		expect(store.byId).toEqual({});
		expect(store.order).toEqual([]);
		expect(store.chatForPresentation('chat-a')?.projectPath).toBe('/stale');

		await store.refreshAfterReconnect();
		expect(store.selectedChatId).toBe('chat-a');
		expect(store.selectedChat?.projectPath).toBe('/fresh');
		expect(store.selectedChat?.lastMessage).toBeUndefined();
		expect(store.order).toEqual(['chat-a']);
	});

	it('clears a retained selection when the replacement controller omits the chat', async () => {
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({ sessions: [chat('chat-a')] }))
			.mockResolvedValueOnce(chatListResponse({ sessions: [chat('chat-b')] }));
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		store.confirmController('server-a');
		await store.refreshChats();
		store.setSelectedChatId('chat-a');

		store.confirmController('server-b');
		expect(store.selectedChatId).toBe('chat-a');
		expect(store.selectedChat).toBeNull();
		expect(store.chatForPresentation('chat-a')?.id).toBe('chat-a');
		await store.refreshAfterReconnect();

		expect(store.selectedChatId).toBeNull();
		expect(store.selectedChat).toBeNull();
		expect(store.order).toEqual(['chat-b']);
	});

	it('discards provisional selection state when the replacement catalog fails', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({ sessions: [chat('chat-a'), chat('chat-old')] }))
			.mockRejectedValueOnce(new ApiError(400, 'Replacement catalog failed'));
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		store.confirmController('server-a');
		await store.refreshChats();
		store.setSelectedChatId('chat-a');

		store.confirmController('server-b');
		expect(store.selectedChat).toBeNull();
		expect(store.chatForPresentation('chat-a')?.id).toBe('chat-a');
		expect(store.order).toEqual([]);
		await store.refreshAfterReconnect();

		expect(store.selectedChatId).toBeNull();
		expect(store.selectedChat).toBeNull();
		expect(store.chatForPresentation('chat-a')).toBeNull();
		expect(store.byId).toEqual({});
		expect(store.order).toEqual([]);
		expect(store.chatListStatus).toBe('error');
		expect(store.chatListError).toBe('Replacement catalog failed');
	});

	it('retains presentation through consecutive replacements until the last one fails', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const replacementB = Promise.withResolvers<ChatListResponse>();
		const replacementC = Promise.withResolvers<ChatListResponse>();
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({ sessions: [chat('chat-a')] }))
			.mockReturnValueOnce(replacementB.promise)
			.mockReturnValueOnce(replacementC.promise);
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		store.confirmController('server-a');
		await store.refreshChats();
		store.setSelectedChatId('chat-a');

		store.confirmController('server-b');
		const refreshingB = store.refreshAfterReconnect();
		store.confirmController('server-c');
		const refreshingC = store.refreshAfterReconnect();
		expect(store.chatForPresentation('chat-a')?.id).toBe('chat-a');
		expect(store.selectedChatId).toBe('chat-a');

		replacementB.resolve(chatListResponse({ sessions: [chat('chat-stale')] }));
		await refreshingB;
		expect(store.chatForPresentation('chat-a')?.id).toBe('chat-a');
		replacementC.reject(new ApiError(400, 'Final replacement catalog failed'));
		await refreshingC;

		expect(store.selectedChatId).toBeNull();
		expect(store.chatForPresentation('chat-a')).toBeNull();
		expect(store.byId).toEqual({});
		expect(store.order).toEqual([]);
	});

	it('keeps a fresh server entry when an older replacement catalog fails', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const replacement = Promise.withResolvers<ChatListResponse>();
		const followUp = Promise.withResolvers<ChatListResponse>();
		const fresh = chat('chat-a', { agentOwnershipEpoch: 'epoch-2', projectPath: '/fresh' });
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({ sessions: [chat('chat-a')] }))
			.mockReturnValueOnce(replacement.promise)
			.mockReturnValueOnce(followUp.promise);
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		store.confirmController('server-a');
		await store.refreshChats();
		store.setSelectedChatId('chat-a');
		store.confirmController('server-b');
		const refreshing = store.refreshAfterReconnect();

		store.upsertServerChat(fresh);
		expect(store.selectedChat?.agentOwnershipEpoch).toBe('epoch-2');
		replacement.reject(new ApiError(400, 'Old replacement catalog failed'));
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledTimes(3));

		expect(store.selectedChatId).toBe('chat-a');
		expect(store.selectedChat?.agentOwnershipEpoch).toBe('epoch-2');
		expect(store.selectedChat?.projectPath).toBe('/fresh');
		followUp.resolve(chatListResponse({ sessions: [fresh] }));
		await refreshing;
		expect(store.selectedChatId).toBe('chat-a');
	});

	it('keeps the first failure visible during a bounded retry that succeeds', async () => {
		vi.useFakeTimers();
		const notifyError = vi.fn();
		const listChats = vi
			.fn()
			.mockRejectedValueOnce(
				new ApiError(500, 'List unavailable', 'INTERNAL_ERROR'),
			)
			.mockResolvedValueOnce(chatListResponse({ workflowRuns: [workflowSidebarRun('run-a')] }));
		const store = new ChatSessionsStore({ listChats, notifyError });
		const refreshing = store.refreshChats();
		await flushMicrotasks();
		expect(store.chatListStatus).toBe('error');
		expect(store.chatListError).toBe('List unavailable');
		expect(store.isLoadingChats).toBe(false);
		expect(notifyError).not.toHaveBeenCalled();

		await vi.advanceTimersByTimeAsync(CHAT_LIST_RETRY_DELAYS_MS[0]);
		await refreshing;
		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.chatListStatus).toBe('ready');
		expect(store.chatListError).toBeNull();
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-a']);
		expect(notifyError).not.toHaveBeenCalled();
	});

	it('stops after bounded retries and exposes the final error', async () => {
		vi.useFakeTimers();
		const notifyError = vi.fn();
		const listChats = vi.fn();
		for (let attempt = 0; attempt <= CHAT_LIST_RETRY_DELAYS_MS.length; attempt += 1) {
			listChats.mockRejectedValueOnce(
				new ApiError(500, 'Still unavailable', 'INTERNAL_ERROR'),
			);
		}
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const store = new ChatSessionsStore({ listChats, notifyError });
		const refreshing = store.refreshChats();
		for (const delay of CHAT_LIST_RETRY_DELAYS_MS) {
			await flushMicrotasks();
			expect(store.chatListError).toBe('Still unavailable');
			await vi.advanceTimersByTimeAsync(delay);
		}
		await refreshing;
		expect(listChats).toHaveBeenCalledTimes(CHAT_LIST_RETRY_DELAYS_MS.length + 1);
		expect(store.chatListStatus).toBe('error');
		expect(store.chatListError).toBe('Still unavailable');
		expect(notifyError).toHaveBeenCalledOnce();
	});

	it('settles new requests immediately while disconnected or without an active owner', async () => {
		const listChats = vi.fn(async () => chatListResponse());
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('owner-a');
		store.setConnected(true);
		store.setConnected(false);
		await store.quietRefreshChats();
		store.setOwner(null, { verifiedLogout: true });
		await store.refreshChats();
		expect(listChats).not.toHaveBeenCalled();
		expect(store.isLoadingChats).toBe(false);
	});

	it('settles order confirmation after its own read while a trailing read is pending', async () => {
		const first = Promise.withResolvers<ChatListResponse>();
		const trailing = Promise.withResolvers<ChatListResponse>();
		const listChats = vi
			.fn()
			.mockReturnValueOnce(first.promise)
			.mockReturnValueOnce(trailing.promise);
		const store = new ChatSessionsStore({ listChats });
		const confirmation = store.refreshOrderSnapshot();
		const trailingRefresh = store.quietRefreshChats();
		first.resolve(chatListResponse({ sessions: [chat('chat-a')] }));
		await expect(confirmation).resolves.toBe(true);
		expect(listChats).toHaveBeenCalledTimes(2);
		trailing.resolve(chatListResponse({ sessions: [chat('chat-a')] }));
		await trailingRefresh;
	});

	it('settles archive mutations with trailing refreshes and projects mixed archive order', async () => {
		const target = chat('target');
		const archivedChat = chat('archived-chat', { isArchived: true, orderGroup: 'archived' });
		const runs = [
			workflowSidebarRun('run-active'),
			workflowSidebarRun('run-archived', { isArchived: true }),
		];
		const initialOrder = ['target', 'run-active', 'other', 'run-archived', 'archived-chat'];
		const archivedOrder = ['run-active', 'other', 'target', 'run-archived', 'archived-chat'];
		const postMutation = Promise.withResolvers<ChatListResponse>();
		const trailing = Promise.withResolvers<ChatListResponse>();
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(
				chatListResponse({
					sessions: [target, chat('other'), archivedChat],
					workflowRuns: runs,
					sidebarOrder: initialOrder,
				}),
			)
			.mockReturnValueOnce(postMutation.promise)
			.mockReturnValueOnce(trailing.promise);
		const store = new ChatSessionsStore({
			listChats,
			setChatArchived: async () => archiveState('target'),
		});
		await store.refreshChats();
		const mutation = store.startArchivingChats(['target']);
		expect(store.sidebarOrder).toEqual(archivedOrder);
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledTimes(2));
		const trailingRefresh = store.quietRefreshChats();
		postMutation.resolve(
			chatListResponse({
				sessions: [
					chat('other'),
					chat('target', { isArchived: true, orderGroup: 'archived' }),
					archivedChat,
				],
				workflowRuns: runs,
				sidebarOrder: archivedOrder,
			}),
		);
		await mutation.completion;
		expect(store.isArchiveMutationPending('target')).toBe(false);
		expect(store.sidebarOrder).toEqual(archivedOrder);
		expect(listChats).toHaveBeenCalledTimes(3);
		trailing.resolve(
			chatListResponse({
				sessions: [
					chat('other'),
					chat('target', { isArchived: true, orderGroup: 'archived' }),
					archivedChat,
				],
				workflowRuns: runs,
				sidebarOrder: archivedOrder,
			}),
		);
		await trailingRefresh;
	});

	it('preserves acknowledged archive order in the mixed roster when its refresh fails', async () => {
		const target = chat('target');
		const archivedChat = chat('archived-chat', { isArchived: true, orderGroup: 'archived' });
		const runs = [
			workflowSidebarRun('run-active'),
			workflowSidebarRun('run-archived', { isArchived: true }),
		];
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(
				chatListResponse({
					sessions: [target, chat('other'), archivedChat],
					workflowRuns: runs,
					sidebarOrder: ['target', 'run-active', 'other', 'run-archived', 'archived-chat'],
				}),
			)
			.mockRejectedValueOnce(new Error('refresh failed'));
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const store = new ChatSessionsStore({
			listChats,
			setChatArchived: async () => archiveState('target'),
		});
		await store.refreshChats();

		await store.startArchivingChats(['target']).completion;
		expect(store.sidebarOrder).toEqual([
			'run-active',
			'other',
			'target',
			'run-archived',
			'archived-chat',
		]);
	});

	it('keeps the fresh signal live when retrying a terminal error', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => {});
		const listChats = vi.fn<typeof listChatsApi>()
			.mockRejectedValueOnce(new Error('Unavailable'))
			.mockResolvedValueOnce(chatListResponse());
		const store = new ChatSessionsStore({ listChats });
		await store.refreshChats();
		expect(store.chatListStatus).toBe('error');
		await store.retryChatList();
		expect(listChats.mock.calls[1]?.[0]?.signal?.aborted).toBe(false);
		expect(store.chatListStatus).toBe('ready');
		expect(store.chatListError).toBeNull();
	});

	it('aborts a hung read and awaits the replacement generation', async () => {
		const fresh = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn<typeof listChatsApi>()
			.mockImplementationOnce(options => new Promise((_, reject) => {
				options?.signal?.addEventListener('abort', () => reject(options.signal?.reason));
			}))
			.mockReturnValueOnce(fresh.promise);
		const store = new ChatSessionsStore({ listChats });
		const first = store.refreshChats();
		const done = vi.fn();
		const retry = store.retryChatList().then(done);
		expect(listChats.mock.calls[0]?.[0]?.signal?.aborted).toBe(true);
		await first;
		await flushMicrotasks();
		expect(listChats).toHaveBeenCalledTimes(2);
		expect(listChats.mock.calls[1]?.[0]?.signal?.aborted).toBe(false);
		expect(done).not.toHaveBeenCalled();
		fresh.resolve(chatListResponse());
		await retry;
		expect(store.chatListStatus).toBe('ready');
	});

	it('coalesces offline retries with reconnect and drops them on owner retirement', async () => {
		const listChats = vi.fn(async () => chatListResponse());
		const store = new ChatSessionsStore({ listChats });
		store.setOwner('a');
		store.setConnected(true);
		store.setConnected(false);
		const retries = [store.retryChatList(), store.retryChatList()];
		expect(store.isLoadingChats).toBe(true);
		expect(listChats).not.toHaveBeenCalled();
		store.setConnected(true);
		await Promise.all([...retries, store.refreshAfterReconnect()]);
		expect(listChats).toHaveBeenCalledOnce();
		expect(store.chatListStatus).toBe('ready');
		store.setConnected(false);
		const abandoned = store.retryChatList();
		store.setOwner(null);
		await abandoned;
		store.setConnected(true);
		expect(listChats).toHaveBeenCalledOnce();
		expect(store.isLoadingChats).toBe(false);
	});

	it('localizes a timeout while waiting for the automatic retry', async () => {
		const listChats = vi.fn().mockRejectedValueOnce(new DOMException('raw', 'TimeoutError'))
			.mockResolvedValueOnce(chatListResponse());
		const store = new ChatSessionsStore({ listChats });
		const first = store.refreshChats();
		await flushMicrotasks();
		expect(store.chatListError).toBe('The request timed out. Please try again.');
		await Promise.all([first, store.retryChatList()]);
	});

	it('cancels backoff for an immediate manual retry without a later duplicate read', async () => {
		vi.useFakeTimers();
		const recovered = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn()
			.mockRejectedValueOnce(new ApiError(500, 'List unavailable', 'INTERNAL_ERROR'))
			.mockReturnValueOnce(recovered.promise);
		const store = new ChatSessionsStore({ listChats });
		store.setConnected(true);
		const initial = store.refreshChats();
		await flushMicrotasks();
		expect(store.chatListStatus).toBe('error');
		expect(store.isLoadingChats).toBe(false);
		expect(listChats).toHaveBeenCalledOnce();

		const retrying = store.retryChatList();
		await flushMicrotasks();
		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.isLoadingChats).toBe(true);
		recovered.resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-recovered')] }));
		await Promise.all([initial, retrying]);
		expect(store.isLoadingChats).toBe(false);
		expect(store.chatListStatus).toBe('ready');

		await vi.advanceTimersByTimeAsync(7_000);
		expect(listChats).toHaveBeenCalledTimes(2);
	});

	it.each(['ready', 'in-flight'] as const)('dedupes the first confirmed connection for an initial %s read', async (scenario) => {
		const pending = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn()
			.mockReturnValueOnce(scenario === 'ready'
				? Promise.resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-a')] }))
				: pending.promise)
			.mockResolvedValueOnce(chatListResponse({ workflowRuns: [workflowSidebarRun('run-reconnected')] }));
		const store = new ChatSessionsStore({ listChats });
		store.setConnected(true);
		const initial = store.refreshChats();
		if (scenario === 'ready') await initial;
		await store.refreshAfterReconnect(true);
		expect(listChats).toHaveBeenCalledOnce();
		if (scenario === 'in-flight') {
			pending.resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-a')] }));
			await initial;
		}

		await store.refreshAfterReconnect(false);
		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-reconnected']);
	});

	it('reconciles a retained list after disconnect before applying first-connection deduplication', async () => {
		const quietRead = Promise.withResolvers<ChatListResponse>();
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(chatListResponse({ sessions: [chat('chat-a')] }))
			.mockResolvedValueOnce(
				chatListResponse({ sessions: [chat('chat-a'), chat('chat-background')] }),
			)
			.mockReturnValueOnce(quietRead.promise)
			.mockResolvedValueOnce(chatListResponse({ sessions: [chat('chat-b')] }));
		const store = new ChatSessionsStore({ listChats });
		store.setConnected(true);
		store.confirmController('server-a');
		await store.refreshChats();
		await store.refreshAfterReconnect(true);
		expect(listChats).toHaveBeenCalledOnce();

		store.setConnected(false);
		store.setConnected(true);
		await store.refreshAfterReconnect(true);

		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.order).toEqual(['chat-a', 'chat-background']);

		const quiet = store.quietRefreshChats();
		store.confirmController('server-b');
		const recovering = store.refreshAfterReconnect(true);
		quietRead.resolve(chatListResponse({ sessions: [chat('chat-stale')] }));
		await Promise.all([quiet, recovering]);

		expect(listChats).toHaveBeenCalledTimes(4);
		expect(store.order).toEqual(['chat-b']);
		await store.refreshAfterReconnect(true);
		expect(listChats).toHaveBeenCalledTimes(4);
	});

	it('does not duplicate an active first-connect retry recovery', async () => {
		vi.useFakeTimers();
		const listChats = vi.fn()
			.mockRejectedValueOnce(new ApiError(500, 'List unavailable', 'INTERNAL_ERROR'))
			.mockResolvedValueOnce(chatListResponse({ workflowRuns: [workflowSidebarRun('run-recovered')] }));
		const store = new ChatSessionsStore({ listChats });
		store.setConnected(true);
		const initial = store.refreshChats();
		await flushMicrotasks();
		expect(store.chatListStatus).toBe('error');
		await store.refreshAfterReconnect(true);
		expect(listChats).toHaveBeenCalledOnce();

		await vi.advanceTimersByTimeAsync(CHAT_LIST_RETRY_DELAYS_MS[0]);
		await initial;
		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-recovered']);
	});

	it('disables retry only during an active quiet recovery request and keeps stale rows', async () => {
		vi.useFakeTimers();
		const recovered = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn()
			.mockResolvedValueOnce(chatListResponse({
				sessions: [chat('chat-a')],
				workflowRuns: [workflowSidebarRun('run-a')],
			}))
			.mockRejectedValueOnce(new ApiError(500, 'List unavailable', 'INTERNAL_ERROR'))
			.mockReturnValueOnce(recovered.promise);
		const store = new ChatSessionsStore({ listChats });
		await store.refreshChats();
		const quiet = store.quietRefreshChats();
		await flushMicrotasks();
		expect(store.chatListError).toBe('List unavailable');
		expect(store.isLoadingChats).toBe(false);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-a']);

		await vi.advanceTimersByTimeAsync(CHAT_LIST_RETRY_DELAYS_MS[0]);
		expect(store.isLoadingChats).toBe(true);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-a']);
		expect(store.chatListError).toBe('List unavailable');
		recovered.resolve(chatListResponse({
			sessions: [chat('chat-a')],
			workflowRuns: [workflowSidebarRun('run-a')],
		}));
		await quiet;
		expect(store.isLoadingChats).toBe(false);
		expect(store.chatListStatus).toBe('ready');
	});

	it('starts a cold disconnected read on socket open without a second covered read', async () => {
		vi.useFakeTimers();
		const response = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn(() => response.promise);
		const store = new ChatSessionsStore({ listChats });
		store.setConnected(false);
		const initial = store.refreshChats();
		await vi.advanceTimersByTimeAsync(COLD_START_SOCKET_WAIT_MS - 1);
		expect(listChats).not.toHaveBeenCalled();

		store.setConnected(true);
		expect(listChats).toHaveBeenCalledOnce();
		response.resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-a')] }));
		await initial;
		await store.refreshAfterReconnect(true);
		await vi.advanceTimersByTimeAsync(1_000);
		expect(listChats).toHaveBeenCalledOnce();
	});

	it('runs the bounded cold-start fallback and reconciles its uncovered read later', async () => {
		vi.useFakeTimers();
		const listChats = vi
			.fn()
			.mockResolvedValueOnce(
				chatListResponse({ workflowRuns: [workflowSidebarRun('run-fallback')] }),
			)
			.mockResolvedValueOnce(
				chatListResponse({ workflowRuns: [workflowSidebarRun('run-reconciled')] }),
			);
		const store = new ChatSessionsStore({ listChats });
		store.setConnected(false);
		const initial = store.refreshChats();
		await vi.advanceTimersByTimeAsync(COLD_START_SOCKET_WAIT_MS);
		await initial;
		expect(listChats).toHaveBeenCalledOnce();
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-fallback']);

		store.setConnected(true);
		store.confirmController('server-a');
		await store.refreshAfterReconnect(true);
		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.workflowRuns.map((run) => run.runId)).toEqual(['run-reconciled']);
	});

	it('cancels a pending cold-start read when the owner is retired', async () => {
		vi.useFakeTimers();
		const listChats = vi.fn(async () => chatListResponse());
		const store = new ChatSessionsStore({ listChats });
		store.setConnected(false);
		const initial = store.refreshChats();
		store.setOwner(null, { verifiedLogout: true });
		await initial;
		await vi.advanceTimersByTimeAsync(COLD_START_SOCKET_WAIT_MS);
		expect(listChats).not.toHaveBeenCalled();
	});
});
