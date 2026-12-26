import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ChatSessionsStore } from '../chat-sessions.svelte';
import { ArchiveUndoController } from '$lib/chat/actions/archive-undo-controller.js';
import { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { SetChatOrderStateResponse } from '$shared/chat-order-contracts';
import type { ChatListEntry, ChatListResponse } from '$shared/chat-list';
import { ApiError, ApiMutationOutcomeUnknownError } from '$lib/api/client';
import { ChatTagMutationBlockedError } from '../chat-tag-mutation-result.js';

vi.mock('$lib/api/chats.js', async (importOriginal) => ({
	...await importOriginal<typeof import('$lib/api/chats.js')>(),
	listChats: vi.fn(),
	deleteChat: vi.fn(),
	setLastSelectedChat: vi.fn(),
	generateChatTitle: vi.fn(),
	replaceChatTags: vi.fn(),
	applyChatTagDelta: vi.fn(),
	transitionChatTags: vi.fn(),
	recoverChatTags: vi.fn(),
	setChatArchived: vi.fn(),
}));

vi.mock('$lib/api/settings.js', () => ({
	updateSessionName: vi.fn(),
}));

import {
	deleteChat,
	generateChatTitle,
	listChats,
	replaceChatTags,
	setLastSelectedChat,
	setChatArchived,
} from '$lib/api/chats.js';
import { updateSessionName } from '$lib/api/settings.js';

const mockListChats = vi.mocked(listChats);
const mockDeleteChat = vi.mocked(deleteChat);
const mockSetLastSelectedChat = vi.mocked(setLastSelectedChat);
const mockGenerateChatTitle = vi.mocked(generateChatTitle);
const mockReplaceChatTags = vi.mocked(replaceChatTags);
const mockSetChatArchived = vi.mocked(setChatArchived);
const mockUpdateSessionName = vi.mocked(updateSessionName);

function archivedState(chatId: string, isArchived = true): SetChatOrderStateResponse {
	return { success: true, chatId, isArchived, isPinned: false, orderGroup: isArchived ? "archived" : "normal", changed: true };
}

async function flushMicrotasks(): Promise<void> {
	for (let remaining = 20; remaining > 0; remaining -= 1) {
		await Promise.resolve();
	}
}

function makeServerSession(overrides: Partial<ChatListEntry> = {}): ChatListEntry {
	return {
		id: 'chat-1',
		agentId: 'claude',
		model: 'sonnet',
		title: 'Chat 1',
		projectPath: '/repo',
		orderGroup: 'normal',
		tags: [],
		permissionMode: 'default',
		thinkingMode: 'none',
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		...overrides,
		parentChatId: overrides.parentChatId ?? null,
		lineage: overrides.lineage ?? null,
		agentOwnershipEpoch: overrides.agentOwnershipEpoch ?? 'epoch-1',
	};
}

describe('ChatSessionsStore IO', () => {
	beforeEach(() => {
		vi.clearAllMocks();
	});

	it('refreshChats fetches sessions and clears loading state', async () => {
		const store = new ChatSessionsStore();
		const sessions = [makeServerSession({ id: 'chat-1' })];
		mockListChats.mockResolvedValue({ sessions,
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: (sessions).map((session) => session.id),
		total: 1, lastSelectedChatId: 'chat-1' });

		await store.refreshChats();

		expect(store.byId['chat-1']?.id).toBe('chat-1');
		expect(store.lastSelectedChatId).toBe('chat-1');
		expect(store.isLoadingChats).toBe(false);
	});

	it('quietRefreshChats does not enable loading state', async () => {
		const store = new ChatSessionsStore();
		store.isLoadingChats = false;
		mockListChats.mockResolvedValue({
			sessions: [makeServerSession({ id: 'chat-2', title: 'Quiet' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-2', title: 'Quiet' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});

		await store.quietRefreshChats();

		expect(store.byId['chat-2']?.title).toBe('Quiet');
		expect(store.isLoadingChats).toBe(false);
	});

	it('reports quiet refresh failures without rejecting a successful mutation caller', async () => {
		const notifyError = vi.fn();
		const store = new ChatSessionsStore({ notifyError });
		mockListChats.mockRejectedValueOnce(new Error('Offline'));
		const log = vi.spyOn(console, 'error').mockImplementation(() => {});
		try {
			await expect(store.quietRefreshChats()).resolves.toBeUndefined();
			expect(notifyError).toHaveBeenCalledWith('Failed to refresh chats.');
			expect(store.chatListError).toBe('Offline');
		} finally {
			log.mockRestore();
		}
	});

	it.each([false, true])(
		'requires an applied post-request order snapshot (follow-up succeeds: %s)',
		async (succeeds) => {
			const oldFetch = Promise.withResolvers<ChatListResponse>();
			const freshFetch = Promise.withResolvers<ChatListResponse>();
			const fetchChats = vi
				.fn<typeof listChats>()
				.mockReturnValueOnce(oldFetch.promise)
				.mockReturnValueOnce(freshFetch.promise);
			const store = new ChatSessionsStore({ listChats: fetchChats });
			const oldRefresh = store.quietRefreshChats();
			const confirmation = store.refreshOrderSnapshot();
			oldFetch.resolve({
				sessions: [makeServerSession({ id: 'old' })],
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ([makeServerSession({ id: 'old' })]).map((session) => session.id),
				total: 1,
				lastSelectedChatId: null,
			});
			await flushMicrotasks();
			expect(fetchChats).toHaveBeenCalledTimes(2);
			if (succeeds)
				freshFetch.resolve({
					sessions: [makeServerSession({ id: 'new' })],
					workflowRuns: [],
					workflowRunsAvailable: true,
					sidebarOrder: ([makeServerSession({ id: 'new' })]).map((session) => session.id),
					total: 1,
					lastSelectedChatId: null,
				});
			else freshFetch.reject(new Error('Offline'));
			expect(await confirmation).toBe(succeeds);
			await oldRefresh;
			expect(store.order).toEqual([succeeds ? 'new' : 'old']);
		},
	);

	it('does not confirm order using a superseded fetch whose replacement fails', async () => {
		const discarded = Promise.withResolvers<ChatListResponse>();
		const fetchChats = vi
			.fn<typeof listChats>()
			.mockReturnValueOnce(discarded.promise)
			.mockRejectedValueOnce(new Error('Offline'));
		const store = new ChatSessionsStore({ listChats: fetchChats });
		const confirmation = store.refreshOrderSnapshot();
		store.applyStartEntry(makeServerSession({ id: 'created' }));
		discarded.resolve({ sessions: [],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: [],
		total: 0, lastSelectedChatId: null });
		expect(await confirmation).toBe(false);
		expect(store.byId.created).toBeDefined();
		expect(fetchChats).toHaveBeenCalledTimes(2);
	});

	it('converges on changed parentage after an older roster fetch without changing selection', async () => {
		const store = new ChatSessionsStore();
		const first = Promise.withResolvers<ChatListResponse>();
		const original = makeServerSession({ id: 'child' });
		store.upsertFromServer([original]);
		store.setSelectedChatId('child');
		mockListChats.mockReturnValueOnce(first.promise).mockResolvedValueOnce({
			sessions: [{ ...original, parentChatId: '1783725900000201', lineage: null }],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([{ ...original, parentChatId: '1783725900000201', lineage: null }]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		const stale = store.quietRefreshChats();
		const invalidated = store.quietRefreshChats();
		first.resolve({ sessions: [original],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: ([original]).map((session) => session.id),
		total: 1, lastSelectedChatId: null });
		await Promise.all([stale, invalidated]);
		expect(mockListChats).toHaveBeenCalledTimes(2);
		expect(store.byId.child?.parentChatId).toBe('1783725900000201');
		expect(store.selectedChatId).toBe('child');
	});

	it('catches up after a delayed creation acknowledgement overwrites newer delegation', async () => {
		const child = makeServerSession({
			id: 'child',
			lineage: {
				sourceChatId: '1783725900000201',
				kind: 'fork',
				transcriptViewId: 'source-view',
				ordinal: 3,
			},
		});
		const assigned = { ...child, parentChatId: '1783725900000202' };
		const refresh = Promise.withResolvers<ChatListResponse>();
		const fetchChats = vi.fn<typeof listChats>().mockReturnValueOnce(refresh.promise);
		const store = new ChatSessionsStore({ listChats: fetchChats });
		store.upsertFromServer([assigned]);
		store.setSelectedChatId('child');
		store.upsertServerChat(child);
		expect(fetchChats).toHaveBeenCalledOnce();
		refresh.resolve({ sessions: [assigned],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: ([assigned]).map((session) => session.id),
		total: 1, lastSelectedChatId: null });
		await flushMicrotasks();
		expect(store.byId.child?.parentChatId).toBe(assigned.parentChatId);
		expect(store.byId.child?.lineage).toEqual(child.lineage);
		expect(store.selectedChatId).toBe('child');
	});

	it('runs a follow-up fetch when refresh is requested during an in-flight fetch', async () => {
		const store = new ChatSessionsStore();
		const first = Promise.withResolvers<ChatListResponse>();
		const staleSessions = [makeServerSession({ id: 'stale', title: 'Stale' })];
		const freshSessions = [makeServerSession({ id: 'fresh', title: 'Fresh' })];
		mockListChats
			.mockReturnValueOnce(first.promise)
			.mockResolvedValueOnce({ sessions: freshSessions,
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: (freshSessions).map((session) => session.id),
			total: 1, lastSelectedChatId: 'fresh' });

		const firstRefresh = store.quietRefreshChats();
		const secondRefresh = store.quietRefreshChats();
		first.resolve({ sessions: staleSessions,
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: (staleSessions).map((session) => session.id),
		total: 1, lastSelectedChatId: 'stale' });
		await Promise.all([firstRefresh, secondRefresh]);

		expect(mockListChats).toHaveBeenCalledTimes(2);
		expect(store.byId['fresh']?.title).toBe('Fresh');
		expect(store.byId['stale']).toBeUndefined();
		expect(store.lastSelectedChatId).toBe('fresh');
	});

	it.each([false, true])('preserves accepted startup across an older list response (empty: %s)', async (empty) => {
		const store = new ChatSessionsStore();
		const beforeSession = Promise.withResolvers<ChatListResponse>();
		const afterSession = Promise.withResolvers<ChatListResponse>();
		const started = makeServerSession({ canReloadFromNativeHistory: true });
		mockListChats
			.mockReturnValueOnce(beforeSession.promise)
			.mockReturnValueOnce(afterSession.promise);

		const refreshing = store.quietRefreshChats();
		store.applyStartEntry(started);
		store.setSelectedChatId(started.id);
		beforeSession.resolve({ sessions: empty ? [] : [makeServerSession()],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: (empty ? [] : [makeServerSession()]).map((session) => session.id),
		total: empty ? 0 : 1, lastSelectedChatId: null });
		await flushMicrotasks();

		expect(store.byId[started.id]?.canReloadFromNativeHistory).toBe(true);
		expect(store.selectedChatId).toBe(started.id);
		expect(mockListChats).toHaveBeenCalledTimes(2);
		afterSession.resolve({ sessions: [started],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: ([started]).map((session) => session.id),
		total: 1, lastSelectedChatId: null });
		await refreshing;
		expect(store.selectedChat?.canReloadFromNativeHistory).toBe(true);
	});

	it('refreshes server truth when a delayed start response follows a newer list snapshot', async () => {
		const store = new ChatSessionsStore();
		const current = makeServerSession({ canReloadFromNativeHistory: true });
		store.upsertFromServer([current]);
		mockListChats.mockResolvedValueOnce({ sessions: [current],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: ([current]).map((session) => session.id),
		total: 1, lastSelectedChatId: null });

		store.applyStartEntry(makeServerSession());
		await flushMicrotasks();

		expect(mockListChats).toHaveBeenCalledTimes(1);
		expect(store.byId[current.id]?.canReloadFromNativeHistory).toBe(true);
	});

	it('does not let an older list response overwrite a newer project binding', async () => {
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ projectPath: '/workspace/a' })]);
		const stale = Promise.withResolvers<ChatListResponse>();
		mockListChats.mockReturnValueOnce(stale.promise);

		const refresh = store.quietRefreshChats();
		store.patchChat('chat-1', { projectPath: '/workspace/b' });
		stale.resolve({
			sessions: [makeServerSession({ projectPath: '/workspace/a' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ projectPath: '/workspace/a' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: 'chat-1',
		});
		await refresh;

		expect(store.byId['chat-1']?.projectPath).toBe('/workspace/b');
	});

	it('fences an older list response across an observed A/B/A binding sequence', async () => {
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ projectPath: '/workspace/a' })]);
		const stale = Promise.withResolvers<ChatListResponse>();
		mockListChats.mockReturnValueOnce(stale.promise);

		const refresh = store.quietRefreshChats();
		store.patchChat('chat-1', { projectPath: '/workspace/b' });
		store.patchChat('chat-1', { projectPath: '/workspace/a' });
		stale.resolve({
			sessions: [makeServerSession({ projectPath: '/workspace/b' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ projectPath: '/workspace/b' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: 'chat-1',
		});
		await refresh;

		expect(store.byId['chat-1']?.projectPath).toBe('/workspace/a');
	});

	it('projects an archive at the front of the archived list until refresh reconciles it', async () => {
		const archive = Promise.withResolvers<SetChatOrderStateResponse>();
		const refresh = Promise.withResolvers<ChatListResponse>();
		mockSetChatArchived.mockReturnValue(archive.promise);
		mockListChats.mockReturnValue(refresh.promise);
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'target', isPinned: true, orderGroup: 'pinned' }),
			makeServerSession({ id: 'normal' }),
			makeServerSession({ id: 'archived', isArchived: true, orderGroup: 'archived' }),
		]);

		const mutation = store.startArchivingChats(['target']);

		expect(mutation.chatIds).toEqual(['target']);
		expect(store.isArchiveMutationPending('target')).toBe(true);
		expect(store.byId.target).toMatchObject({
			isArchived: true,
			isPinned: false,
			orderGroup: 'archived',
		});
		expect(store.orderedChats.filter((chat) => chat.isArchived).map((chat) => chat.id)).toEqual([
			'target',
			'archived',
		]);
		expect(store.startArchivingChats(['target']).chatIds).toEqual([]);
		await flushMicrotasks();
		expect(mockSetChatArchived).toHaveBeenCalledOnce();

		archive.resolve(archivedState("target"));
		await flushMicrotasks();
		expect(store.isArchiveMutationPending('target')).toBe(true);
		refresh.resolve({
			sessions: [
				makeServerSession({ id: 'normal' }),
				makeServerSession({ id: 'target', isArchived: true, orderGroup: 'archived' }),
				makeServerSession({ id: 'archived', isArchived: true, orderGroup: 'archived' }),
			],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([
				makeServerSession({ id: 'normal' }),
				makeServerSession({ id: 'target', isArchived: true, orderGroup: 'archived' }),
				makeServerSession({ id: 'archived', isArchived: true, orderGroup: 'archived' }),
			]).map((session) => session.id),
			total: 3,
			lastSelectedChatId: null,
		});
		await mutation.completion;

		expect(store.isArchiveMutationPending('target')).toBe(false);
		expect(store.orderedChats.filter((chat) => chat.isArchived).map((chat) => chat.id)).toEqual([
			'target',
			'archived',
		]);
	});

	it.each(['mixed batch', 'lost response'])('offers Undo for reconciled archives after %s', async (scenario) => {
		const archivedId = scenario === 'mixed batch' ? 'second' : 'first';
		const chatIds = scenario === 'mixed batch' ? ['first', 'second'] : ['first'];
		mockSetChatArchived.mockImplementation(async ({ chatId }) => {
			if (chatId === 'first') throw new Error('response lost');
			return archivedState(chatId);
		});
		mockListChats.mockResolvedValue({ sessions: chatIds.map((id) => makeServerSession({ id, isArchived: id === archivedId, orderGroup: id === archivedId ? 'archived' : 'normal' })),
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: (chatIds.map((id) => makeServerSession({ id, isArchived: id === archivedId, orderGroup: id === archivedId ? 'archived' : 'normal' }))).map((session) => session.id),
		total: chatIds.length, lastSelectedChatId: null });
		const store = new ChatSessionsStore();
		store.upsertFromServer(chatIds.map((id) => makeServerSession({ id })));
		const notifications = new NotificationsStore();
		const controller = new ArchiveUndoController(store, notifications);
		const restore = vi.spyOn(store, 'startUnarchivingChats').mockReturnValue({ chatIds: [archivedId], completion: Promise.resolve() });
		await expect(controller.startArchivingChats(chatIds).completion).rejects.toThrow('response lost');
		expect(notifications.items).toHaveLength(1);
		notifications.items[0]!.action!.onClick();
		expect(restore).toHaveBeenCalledExactlyOnceWith([archivedId]);
	});

	it('Undo requests an explicit restore when another client already restored the stale local chat', async () => {
		let serverArchived = true;
		mockSetChatArchived.mockImplementation(async ({ chatId, isArchived }) => {
			serverArchived = isArchived;
			return archivedState(chatId, isArchived);
		});
		mockListChats.mockImplementation(async () => ({ sessions: [makeServerSession({ id: 'target', isArchived: serverArchived, orderGroup: serverArchived ? 'archived' : 'normal' })],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: ([makeServerSession({ id: 'target', isArchived: serverArchived, orderGroup: serverArchived ? 'archived' : 'normal' })]).map((session) => session.id),
		total: 1, lastSelectedChatId: null }));
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ id: 'target' })]);
		const notifications = new NotificationsStore();
		const controller = new ArchiveUndoController(store, notifications);
		await controller.startArchivingChats(['target']).completion;
		serverArchived = false;
		expect(store.byId.target?.isArchived).toBe(true);
		const restore = vi.spyOn(store, 'startUnarchivingChats');
		notifications.items[0]!.action!.onClick();
		await restore.mock.results[0]!.value.completion;
		expect(mockSetChatArchived).toHaveBeenLastCalledWith({ chatId: 'target', isArchived: false });
		expect(serverArchived).toBe(false);
		expect(store.byId.target?.isArchived).toBe(false);
	});

	it('uses refreshed server truth when an archive response fails after committing', async () => {
		mockSetChatArchived.mockRejectedValue(new Error('response lost'));
		mockListChats.mockResolvedValue({
			sessions: [makeServerSession({ id: 'target', isArchived: true, orderGroup: 'archived' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'target', isArchived: true, orderGroup: 'archived' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ id: 'target' })]);

		const mutation = store.startArchivingChats(['target']);
		await expect(mutation.completion).rejects.toThrow('response lost');

		expect(mockListChats).toHaveBeenCalledOnce();
		expect(store.byId.target?.isArchived).toBe(true);
		expect(store.isArchiveMutationPending('target')).toBe(false);
	});

	it('restores the latest local record when archive mutation and recovery refresh fail', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		mockSetChatArchived.mockRejectedValue(new Error('offline'));
		mockListChats.mockRejectedValue(new Error('refresh offline'));
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'target', title: 'Original' }),
			makeServerSession({ id: 'archived', isArchived: true, orderGroup: 'archived' }),
		]);

		const notifications = new NotificationsStore();
		const controller = new ArchiveUndoController(store, notifications);
		const mutation = controller.startArchivingChats(['target']);
		store.patchChat('target', { title: 'Updated while pending' });
		await expect(mutation.completion).rejects.toThrow('offline');

		expect(store.byId.target).toMatchObject({
			title: 'Updated while pending',
			isArchived: false,
			isPinned: false,
			orderGroup: 'normal',
		});
		expect(store.order).toEqual(['target', 'archived']);
		expect(notifications.items).toHaveLength(0);
	});

	it('keeps an acknowledged archive when reconciliation fails', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		mockSetChatArchived.mockResolvedValue(archivedState("target"));
		mockListChats.mockRejectedValue(new Error('refresh offline'));
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'target' }),
			makeServerSession({ id: 'archived', isArchived: true, orderGroup: 'archived' }),
		]);

		const mutation = store.startArchivingChats(['target']);
		await mutation.completion;

		expect(store.byId.target).toMatchObject({ isArchived: true, orderGroup: 'archived' });
		expect(store.orderedChats.map((chat) => chat.id)).toEqual(['target', 'archived']);
	});

	it('keeps an acknowledged archive when a tag response settles during failed reconciliation', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const archive = Promise.withResolvers<SetChatOrderStateResponse>();
		const refresh = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn()
			.mockReturnValueOnce(refresh.promise)
			.mockRejectedValueOnce(new Error('follow-up refresh failed'));
		const applyChatTagDelta = vi.fn().mockResolvedValue({
			success: true as const,
			chatId: 'target',
			tags: ['urgent'],
			addedTags: ['urgent'],
			removedTags: [],
		});
		const store = new ChatSessionsStore({
			listChats,
			applyChatTagDelta,
			setChatArchived: () => archive.promise,
		});
		store.upsertFromServer([makeServerSession({ id: 'target' })]);

		const archiveMutation = store.startArchivingChats(['target']);
		await flushMicrotasks();
		archive.resolve(archivedState("target"));
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledOnce());

		await store.applyChatTagDelta({ chatId: 'target', addTags: ['urgent'] });
		refresh.reject(new Error('refresh failed'));
		await archiveMutation.completion;

		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.byId.target).toMatchObject({
			isArchived: true,
			orderGroup: 'archived',
			tags: ['urgent'],
		});
	});

	it('uses the final failed follow-up refresh when preserving an acknowledged archive', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const staleRefresh = Promise.withResolvers<ChatListResponse>();
		mockListChats
			.mockReturnValueOnce(staleRefresh.promise)
			.mockRejectedValueOnce(new Error('follow-up refresh failed'));
		mockSetChatArchived.mockResolvedValue(archivedState("target"));
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ id: 'target' })]);

		const initialRefresh = store.quietRefreshChats();
		const mutation = store.startArchivingChats(['target']);
		await flushMicrotasks();
		staleRefresh.resolve({
			sessions: [makeServerSession({ id: 'target' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'target' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		await Promise.all([initialRefresh, mutation.completion]);

		expect(mockListChats).toHaveBeenCalledTimes(2);
		expect(store.byId.target).toMatchObject({ isArchived: true, orderGroup: 'archived' });
		expect(store.isArchiveMutationPending('target')).toBe(false);
	});

	it('preserves newer server truth when a later coalesced refresh fails', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const firstRefresh = Promise.withResolvers<ChatListResponse>();
		const secondArchive = Promise.withResolvers<SetChatOrderStateResponse>();
		mockSetChatArchived.mockImplementation(({ chatId }) =>
			chatId === 'first'
				? Promise.resolve(archivedState("first"))
				: secondArchive.promise,
		);
		mockListChats
			.mockReturnValueOnce(firstRefresh.promise)
			.mockRejectedValueOnce(new Error('follow-up refresh failed'));
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'first' }),
			makeServerSession({ id: 'second' }),
		]);

		const firstMutation = store.startArchivingChats(['first']);
		await vi.waitFor(() => expect(mockListChats).toHaveBeenCalledOnce());
		const secondMutation = store.startArchivingChats(['second']);
		secondArchive.resolve(archivedState("second"));
		await flushMicrotasks();
		firstRefresh.resolve({
			sessions: [
				makeServerSession({ id: 'first', isPinned: true, orderGroup: 'pinned' }),
				makeServerSession({ id: 'second' }),
			],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([
				makeServerSession({ id: 'first', isPinned: true, orderGroup: 'pinned' }),
				makeServerSession({ id: 'second' }),
			]).map((session) => session.id),
			total: 2,
			lastSelectedChatId: null,
		});
		await Promise.all([firstMutation.completion, secondMutation.completion]);

		expect(mockListChats).toHaveBeenCalledTimes(2);
		expect(store.byId.first).toMatchObject({
			isArchived: false,
			isPinned: true,
			orderGroup: 'pinned',
		});
		expect(store.byId.second?.isArchived).toBe(true);
	});

	it('preserves newer server truth for an early-settling bulk archive', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const firstArchive = Promise.withResolvers<SetChatOrderStateResponse>();
		const secondArchive = Promise.withResolvers<SetChatOrderStateResponse>();
		mockSetChatArchived.mockImplementation(({ chatId }) =>
			chatId === 'first' ? firstArchive.promise : secondArchive.promise,
		);
		mockListChats
			.mockResolvedValueOnce({
				sessions: [
					makeServerSession({ id: 'first', isPinned: true, orderGroup: 'pinned' }),
					makeServerSession({ id: 'second' }),
				],
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ([
					makeServerSession({ id: 'first', isPinned: true, orderGroup: 'pinned' }),
					makeServerSession({ id: 'second' }),
				]).map((session) => session.id),
				total: 2,
				lastSelectedChatId: null,
			})
			.mockRejectedValueOnce(new Error('final refresh failed'));
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'first' }),
			makeServerSession({ id: 'second' }),
		]);

		const mutation = store.startArchivingChats(['first', 'second']);
		await flushMicrotasks();
		firstArchive.resolve(archivedState("first"));
		await flushMicrotasks();
		await store.quietRefreshChats();

		secondArchive.resolve(archivedState("second"));
		await mutation.completion;

		expect(mockListChats).toHaveBeenCalledTimes(2);
		expect(store.byId.first).toMatchObject({
			isArchived: false,
			isPinned: true,
			orderGroup: 'pinned',
		});
		expect(store.byId.second?.isArchived).toBe(true);
	});

	it('preserves a newer single-chat server response after a bulk member settles', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const secondArchive = Promise.withResolvers<SetChatOrderStateResponse>();
		mockSetChatArchived.mockImplementation(({ chatId }) =>
			chatId === 'first'
				? Promise.resolve(archivedState("first"))
				: secondArchive.promise,
		);
		mockListChats.mockRejectedValue(new Error('final refresh failed'));
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'first' }),
			makeServerSession({ id: 'second' }),
		]);

		const mutation = store.startArchivingChats(['first', 'second']);
		await flushMicrotasks();
		store.upsertServerChat(
			makeServerSession({ id: 'first', isPinned: true, orderGroup: 'pinned' }),
		);
		secondArchive.resolve(archivedState("second"));
		await mutation.completion;

		expect(store.byId.first).toMatchObject({
			isArchived: false,
			isPinned: true,
			orderGroup: 'pinned',
		});
		expect(store.byId.second?.isArchived).toBe(true);
	});

	it('keeps a newer optimistic archive when disjoint operations settle in reverse order', async () => {
		const firstArchive = Promise.withResolvers<SetChatOrderStateResponse>();
		const secondArchive = Promise.withResolvers<SetChatOrderStateResponse>();
		mockSetChatArchived.mockImplementation(({ chatId }) =>
			chatId === 'first' ? firstArchive.promise : secondArchive.promise,
		);
		mockListChats
			.mockResolvedValueOnce({
				sessions: [
					makeServerSession({ id: 'first' }),
					makeServerSession({ id: 'second', isArchived: true, orderGroup: 'archived' }),
				],
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ([
					makeServerSession({ id: 'first' }),
					makeServerSession({ id: 'second', isArchived: true, orderGroup: 'archived' }),
				]).map((session) => session.id),
				total: 2,
				lastSelectedChatId: null,
			})
			.mockResolvedValueOnce({
				sessions: [
					makeServerSession({ id: 'first', isArchived: true, orderGroup: 'archived' }),
					makeServerSession({ id: 'second', isArchived: true, orderGroup: 'archived' }),
				],
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ([
					makeServerSession({ id: 'first', isArchived: true, orderGroup: 'archived' }),
					makeServerSession({ id: 'second', isArchived: true, orderGroup: 'archived' }),
				]).map((session) => session.id),
				total: 2,
				lastSelectedChatId: null,
			});
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'first' }),
			makeServerSession({ id: 'second' }),
		]);

		const firstMutation = store.startArchivingChats(['first']);
		const secondMutation = store.startArchivingChats(['second']);
		expect(store.orderedChats.map((chat) => chat.id)).toEqual(['second', 'first']);

		secondArchive.resolve(archivedState("second"));
		await secondMutation.completion;
		expect(store.byId.first?.isArchived).toBe(true);
		expect(store.isArchiveMutationPending('first')).toBe(true);
		expect(store.isArchiveMutationPending('second')).toBe(false);

		firstArchive.resolve(archivedState("first"));
		await firstMutation.completion;
		expect(store.orderedChats.map((chat) => chat.id)).toEqual(['first', 'second']);
		expect(store.isArchiveMutationPending('first')).toBe(false);
	});

	it('waits for every bulk archive result before one recovery refresh', async () => {
		const first = Promise.withResolvers<SetChatOrderStateResponse>();
		const second = Promise.withResolvers<SetChatOrderStateResponse>();
		mockSetChatArchived.mockImplementation(({ chatId }) => {
			return chatId === 'first' ? first.promise : second.promise;
		});
		mockListChats.mockResolvedValue({
			sessions: [
				makeServerSession({ id: 'first' }),
				makeServerSession({ id: 'second', isArchived: true, orderGroup: 'archived' }),
			],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([
				makeServerSession({ id: 'first' }),
				makeServerSession({ id: 'second', isArchived: true, orderGroup: 'archived' }),
			]).map((session) => session.id),
			total: 2,
			lastSelectedChatId: null,
		});
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'first' }),
			makeServerSession({ id: 'second' }),
		]);

		const mutation = store.startArchivingChats(['first', 'second']);
		first.reject(new Error('first failed'));
		await Promise.resolve();
		expect(mockListChats).not.toHaveBeenCalled();
		expect(store.isArchiveMutationPending('first')).toBe(true);
		expect(store.isArchiveMutationPending('second')).toBe(true);

		second.resolve(archivedState("second"));
		await expect(mutation.completion).rejects.toThrow('first failed');

		expect(mockListChats).toHaveBeenCalledOnce();
		expect(store.byId.first?.isArchived).toBe(false);
		expect(store.byId.second?.isArchived).toBe(true);
		expect(store.isArchiveMutationPending('first')).toBe(false);
		expect(store.isArchiveMutationPending('second')).toBe(false);
	});

	it('keeps unarchive placement unchanged until the mutation reconciles', async () => {
		const unarchive = Promise.withResolvers<SetChatOrderStateResponse>();
		mockSetChatArchived.mockReturnValue(unarchive.promise);
		mockListChats.mockResolvedValue({
			sessions: [makeServerSession({ id: 'target', orderGroup: 'normal' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'target', orderGroup: 'normal' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		const store = new ChatSessionsStore();
		store.upsertFromServer([
			makeServerSession({ id: 'archived-first', isArchived: true, orderGroup: 'archived' }),
			makeServerSession({ id: 'target', isArchived: true, orderGroup: 'archived' }),
		]);

		const mutation = store.startUnarchivingChats(['target']);

		expect(store.byId.target?.isArchived).toBe(true);
		expect(store.isArchiveMutationPending('target')).toBe(true);
		expect(store.isChatOptimisticallyArchived('target')).toBe(false);
		expect(store.order).toEqual(['archived-first', 'target']);
		expect(store.startArchivingChats(['target']).chatIds).toEqual([]);
		unarchive.resolve(archivedState("target", false));
		await mutation.completion;

		expect(store.byId.target?.isArchived).toBe(false);
		expect(store.isArchiveMutationPending('target')).toBe(false);
	});

	it('retains archive ownership while a removed chat is restored', async () => {
		const archive = Promise.withResolvers<SetChatOrderStateResponse>();
		mockSetChatArchived.mockReturnValue(archive.promise);
		mockListChats.mockResolvedValue({
			sessions: [makeServerSession({ id: 'target', isArchived: true, orderGroup: 'archived' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'target', isArchived: true, orderGroup: 'archived' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ id: 'target' })]);
		const mutation = store.startArchivingChats(['target']);

		store.removeChat('target');
		expect(store.isArchiveMutationPending('target')).toBe(true);
		await store.quietRefreshChats();
		expect(store.startUnarchivingChats(['target']).chatIds).toEqual([]);
		archive.resolve(archivedState("target"));
		await mutation.completion;

		expect(mockSetChatArchived).toHaveBeenCalledOnce();
		expect(store.byId.target).toMatchObject({ isArchived: true, orderGroup: 'archived' });
		expect(store.isArchiveMutationPending('target')).toBe(false);
	});

	it.each([
		{
			failure: new ApiError(
				503,
				'Workflow storage is unavailable, so chats it may reference cannot be deleted.',
				'WORKFLOW_STORAGE_UNAVAILABLE',
				undefined,
				true,
			),
			message: 'Workflow storage is unavailable, so chats it may reference cannot be deleted.',
		},
		{ failure: 'delete failed', message: 'Failed to delete chat.' },
	])('notifies and refreshes when remote delete fails with $message', async ({ failure, message }) => {
		const notifyError = vi.fn();
		const store = new ChatSessionsStore({ notifyError });
		mockDeleteChat.mockRejectedValue(failure);
		mockListChats.mockResolvedValue({ sessions: [],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: [],
		total: 0, lastSelectedChatId: null });

		await store.deleteRemoteChat('chat-1');
		await Promise.resolve();

		expect(notifyError).toHaveBeenCalledWith(message);
		expect(mockListChats).toHaveBeenCalledTimes(1);
	});

	it('notifies when remote rename fails', async () => {
		const notifyError = vi.fn();
		const store = new ChatSessionsStore({ notifyError });
		store.upsertFromServer([makeServerSession()]);
		mockUpdateSessionName.mockRejectedValue(new Error('rename failed'));

		const renamed = await store.renameChat('chat-1', 'New Title');

		expect(mockUpdateSessionName).toHaveBeenCalledWith('chat-1', 'New Title');
		expect(notifyError).toHaveBeenCalledWith('Failed to rename chat.');
		expect(renamed).toBe(false);
		expect(store.byId['chat-1']?.title).toBe('Chat 1');
	});

	it.each([true, false])('applies the confirmed rename without a WebSocket echo (changed: %s)', async (changed) => {
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession()]);
		mockUpdateSessionName.mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			title: 'Updated title',
			changed,
		});

		const renamed = await store.renameChat('chat-1', 'New Title');

		expect(mockUpdateSessionName).toHaveBeenCalledWith('chat-1', 'New Title');
		expect(renamed).toBe(true);
		expect(store.byId['chat-1']?.title).toBe('Updated title');
		expect(mockListChats).not.toHaveBeenCalled();
	});

	it.each([
		{ source: 'event', initialTitle: 'Chat 1' },
		{ source: 'response', initialTitle: 'Chat 1' },
		{ source: 'event', initialTitle: 'Renamed' },
		{ source: 'response', initialTitle: 'Renamed' },
	])('fences an older list after a title $source (previous title: $initialTitle)', async ({ source, initialTitle }) => {
		const staleList = Promise.withResolvers<ChatListResponse>();
		const freshList = Promise.withResolvers<ChatListResponse>();
		const fetchChats = vi.fn<typeof listChats>()
			.mockReturnValueOnce(staleList.promise)
			.mockReturnValueOnce(freshList.promise);
		const store = new ChatSessionsStore({
			listChats: fetchChats,
			updateSessionName: async () => ({
				success: true,
				chatId: 'chat-1',
				title: 'Renamed',
				changed: true,
			}),
		});
		store.upsertFromServer([makeServerSession({ title: initialTitle })]);

		const refreshing = store.quietRefreshChats();
		if (source === 'event') {
			store.patchChat('chat-1', { title: 'Renamed' });
		} else {
			await store.renameChat('chat-1', 'Renamed');
		}
		staleList.resolve({ sessions: [makeServerSession()],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: ([makeServerSession()]).map((session) => session.id),
		total: 1, lastSelectedChatId: null });
		await flushMicrotasks();

		expect(store.byId['chat-1']?.title).toBe('Renamed');
		expect(fetchChats).toHaveBeenCalledTimes(2);
		freshList.resolve({
			sessions: [makeServerSession({ title: 'Renamed', isPinned: true, orderGroup: 'pinned' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ title: 'Renamed', isPinned: true, orderGroup: 'pinned' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		await refreshing;
		expect(store.byId['chat-1']).toMatchObject({ title: 'Renamed', isPinned: true });
	});

	it('reconciles a delayed rename response instead of replacing a newer title', async () => {
		const renameResponse = Promise.withResolvers<Awaited<ReturnType<typeof updateSessionName>>>();
		const refreshedList = Promise.withResolvers<ChatListResponse>();
		const fetchChats = vi.fn<typeof listChats>().mockReturnValueOnce(refreshedList.promise);
		const store = new ChatSessionsStore({
			updateSessionName: () => renameResponse.promise,
			listChats: fetchChats,
		});
		store.upsertFromServer([makeServerSession()]);

		const renaming = store.renameChat('chat-1', 'First rename');
		store.patchChat('chat-1', { title: 'Newer rename' });
		renameResponse.resolve({ success: true, chatId: 'chat-1', title: 'First rename', changed: true });
		await flushMicrotasks();
		expect(store.byId['chat-1']?.title).toBe('Newer rename');
		expect(fetchChats).toHaveBeenCalledOnce();
		refreshedList.resolve({
			sessions: [makeServerSession({ title: 'Newer rename' })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ title: 'Newer rename' })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		expect(await renaming).toBe(true);
		expect(store.byId['chat-1']?.title).toBe('Newer rename');
	});

	it('does not refetch when the rename event already installed the confirmed title', async () => {
		const renameResponse = Promise.withResolvers<Awaited<ReturnType<typeof updateSessionName>>>();
		const store = new ChatSessionsStore({ updateSessionName: () => renameResponse.promise });
		store.upsertFromServer([makeServerSession()]);

		const renaming = store.renameChat('chat-1', 'Renamed');
		store.patchChat('chat-1', { title: 'Renamed' });
		renameResponse.resolve({ success: true, chatId: 'chat-1', title: 'Renamed', changed: true });

		expect(await renaming).toBe(true);
		expect(store.byId['chat-1']?.title).toBe('Renamed');
		expect(mockListChats).not.toHaveBeenCalled();
	});

	it('does not restore a chat deleted while its rename was in flight', async () => {
		const renameResponse = Promise.withResolvers<Awaited<ReturnType<typeof updateSessionName>>>();
		const store = new ChatSessionsStore({ updateSessionName: () => renameResponse.promise });
		store.upsertFromServer([makeServerSession()]);

		const renaming = store.renameChat('chat-1', 'Renamed');
		store.removeChat('chat-1');
		renameResponse.resolve({ success: true, chatId: 'chat-1', title: 'Renamed', changed: true });

		expect(await renaming).toBe(true);
		expect(store.hasChat('chat-1')).toBe(false);
		expect(mockListChats).not.toHaveBeenCalled();
	});

	it('persists tags and patches the server response into the chat record', async () => {
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['existing'] })]);
		mockReplaceChatTags.mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			tags: ['existing', 'urgent'],
			addedTags: ['urgent'],
			removedTags: [],
		});
		mockListChats.mockResolvedValue({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['existing', 'urgent'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['existing', 'urgent'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: 'chat-1',
		});

		await expect(store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['existing', 'urgent'],
		})).resolves.toMatchObject({ success: true });

		expect(mockReplaceChatTags).toHaveBeenCalledWith({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['existing', 'urgent'],
		});
		expect(mockListChats).toHaveBeenCalledTimes(1);
		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);
	});

	it('runs a follow-up refresh when an older chat-list fetch overlaps a tag mutation', async () => {
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['existing'] })]);
		const staleFetch = Promise.withResolvers<ChatListResponse>();
		mockListChats.mockReturnValueOnce(staleFetch.promise).mockResolvedValueOnce({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['existing', 'urgent'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['existing', 'urgent'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: 'chat-1',
		});
		mockReplaceChatTags.mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			tags: ['existing', 'urgent'],
			addedTags: ['urgent'],
			removedTags: [],
		});

		const initialRefresh = store.quietRefreshChats();
		const mutation = store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['existing', 'urgent'],
		});
		await Promise.resolve();
		staleFetch.resolve({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['existing'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['existing'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: 'chat-1',
		});

		await expect(Promise.all([initialRefresh, mutation])).resolves.toEqual([
			undefined,
			expect.objectContaining({ success: true }),
		]);
		expect(mockListChats).toHaveBeenCalledTimes(2);
		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);
	});

	it('retains a reconciliation fence until a post-settlement chat-list read succeeds', async () => {
		const staleFetch = Promise.withResolvers<ChatListResponse>();
		const mutation = Promise.withResolvers<{
			success: true;
			chatId: string;
			tags: string[];
			addedTags: string[];
			removedTags: string[];
		}>();
		const listChats = vi.fn()
			.mockReturnValueOnce(staleFetch.promise)
			.mockRejectedValueOnce(new Error('refresh failed'))
			.mockResolvedValueOnce({
				sessions: [makeServerSession({ id: 'chat-1', tags: ['existing', 'urgent'] })],
				workflowRuns: [],
				workflowRunsAvailable: true,
				sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['existing', 'urgent'] })]).map((session) => session.id),
				total: 1,
				lastSelectedChatId: null,
			});
		const replaceChatTags = vi.fn(() => mutation.promise);
		const store = new ChatSessionsStore({ listChats, replaceChatTags });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['existing'] })]);

		const oldListRequest = store.quietRefreshChats();
		const tagMutation = store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['existing', 'urgent'],
		});
		staleFetch.resolve({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['existing'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['existing'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		await oldListRequest;
		mutation.resolve({
			success: true,
			chatId: 'chat-1',
			tags: ['existing', 'urgent'],
			addedTags: ['urgent'],
			removedTags: [],
		});

		await expect(tagMutation).resolves.toMatchObject({ success: true });
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledTimes(2));
		expect(store.byId['chat-1'].tags).toEqual(['existing']);
		expect(store.tagReconciliationKind('chat-1')).toBe('committed-refresh');
		await expect(store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['review'],
		})).rejects.toMatchObject({ reconciliationKind: 'committed-refresh' });
		expect(replaceChatTags).toHaveBeenCalledTimes(1);

		await expect(store.retryTagReconciliation('chat-1')).resolves.toBeUndefined();
		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);
		expect(store.tagReconciliationKind('chat-1')).toBeNull();
	});

	it('preserves a successful tag mutation when its convergence refresh fails', async () => {
		const notifyError = vi.fn();
		const store = new ChatSessionsStore({ notifyError });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['existing'] })]);
		mockReplaceChatTags.mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			tags: ['existing', 'urgent'],
			addedTags: ['urgent'],
			removedTags: [],
		});
		mockListChats.mockRejectedValue(new Error('refresh failed'));

		await expect(store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['existing', 'urgent'],
		})).resolves.toMatchObject({ success: true });

		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);
		expect(notifyError).toHaveBeenCalledWith('Failed to refresh chats.');
	});

	it('does not let a pre-settlement list response replace acknowledged tags', async () => {
		const staleFetch = Promise.withResolvers<ChatListResponse>();
		const listChats = vi.fn()
			.mockReturnValueOnce(staleFetch.promise)
			.mockRejectedValueOnce(new Error('refresh failed'));
		const replaceChatTags = vi.fn().mockResolvedValue({
			success: true as const,
			chatId: 'chat-1',
			tags: ['existing', 'urgent'],
			addedTags: ['urgent'],
			removedTags: [],
		});
		const store = new ChatSessionsStore({ listChats, replaceChatTags });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['existing'] })]);

		const oldListRequest = store.quietRefreshChats();
		await expect(store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['existing', 'urgent'],
		})).resolves.toMatchObject({ success: true });
		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);

		staleFetch.resolve({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['existing'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['existing'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		await oldListRequest;

		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);
		expect(store.tagReconciliationKind('chat-1')).toBeNull();
	});

	it('does not let a pre-recovery list response replace confirmed tags', async () => {
		const staleFetch = Promise.withResolvers<ChatListResponse>();
		const recovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const listChats = vi.fn()
			.mockReturnValueOnce(staleFetch.promise)
			.mockRejectedValueOnce(new Error('refresh failed'));
		const unknown = new ApiError(503, 'Confirmation required', 'CHAT_TAG_SAVE_UNKNOWN');
		const store = new ChatSessionsStore({
			listChats,
			applyChatTagDelta: vi.fn().mockRejectedValue(unknown),
			recoverChatTags: vi.fn(() => recovery.promise),
		});
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['existing'] })]);

		const oldListRequest = store.quietRefreshChats();
		await expect(store.applyChatTagDelta({
			chatId: 'chat-1',
			addTags: ['urgent'],
		})).rejects.toBe(unknown);
		recovery.resolve({ success: true, chatId: 'chat-1', tags: ['existing', 'urgent'] });
		await vi.waitFor(() => expect(store.tagReconciliationKind('chat-1')).toBeNull());
		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);

		staleFetch.resolve({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['existing'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['existing'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		await oldListRequest;

		expect(listChats).toHaveBeenCalledTimes(2);
		expect(store.byId['chat-1'].tags).toEqual(['existing', 'urgent']);
		expect(store.tagReconciliationKind('chat-1')).toBeNull();
	});

	it('reports a failed persisted tag mutation without changing local tags', async () => {
		const notifyError = vi.fn();
		const store = new ChatSessionsStore({ notifyError });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['existing'] })]);
		mockReplaceChatTags.mockRejectedValue(new Error('tag update failed'));

		await expect(store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['existing'],
			tags: ['urgent'],
		})).rejects.toThrow('tag update failed');

		expect(store.byId['chat-1'].tags).toEqual(['existing']);
	});

	it('reconciles authoritative tags from a replacement conflict without WebSocket delivery', async () => {
		const conflict = new ApiError(
			409,
			'Chat tags changed',
			'CHAT_TAG_REVISION_CONFLICT',
			undefined,
			true,
			{
				success: false,
				error: 'Chat tags changed',
				errorCode: 'CHAT_TAG_REVISION_CONFLICT',
				retryable: true,
				currentTags: ['approved', 'ready'],
			},
		);
		const replaceChatTags = vi.fn().mockRejectedValue(conflict);
		const listChats = vi.fn().mockResolvedValue({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['approved', 'ready'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['approved', 'ready'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		const store = new ChatSessionsStore({ replaceChatTags, listChats });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		await expect(store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['ready'],
			tags: ['ready', 'urgent'],
		})).rejects.toBe(conflict);

		expect(store.byId['chat-1'].tags).toEqual(['approved', 'ready']);
		expect(replaceChatTags).toHaveBeenCalledOnce();
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledOnce());
	});

	it('distinguishes a rejected conflict that still needs a canonical refresh', async () => {
		const conflict = new ApiError(
			409,
			'Chat tags changed',
			'CHAT_TAG_REVISION_CONFLICT',
			undefined,
			true,
			{
				success: false,
				error: 'Chat tags changed',
				errorCode: 'CHAT_TAG_REVISION_CONFLICT',
				retryable: true,
				currentTags: ['approved', 'ready'],
			},
		);
		const mutation = Promise.withResolvers<never>();
		const listChats = vi.fn().mockRejectedValue(new Error('refresh failed'));
		const store = new ChatSessionsStore({
			replaceChatTags: vi.fn(() => mutation.promise),
			listChats,
		});
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		const pending = store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['ready'],
			tags: ['ready', 'urgent'],
		});
		store.upsertServerChat(makeServerSession({ id: 'chat-1', tags: ['newer'] }));
		mutation.reject(conflict);

		await expect(pending).rejects.toBe(conflict);
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledTimes(2));
		expect(store.byId['chat-1'].tags).toEqual(['newer']);
		expect(store.tagReconciliationKind('chat-1')).toBe('conflict-refresh');
	});

	it('marks every tag writer pending and enters recovery after an unknown outcome', async () => {
		const mutation = Promise.withResolvers<{
			success: true;
			chatId: string;
			tags: string[];
			addedTags: string[];
			removedTags: string[];
		}>();
		const recovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const store = new ChatSessionsStore({
			replaceChatTags: () => mutation.promise,
			recoverChatTags: () => recovery.promise,
		});
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		const pending = store.replaceChatTags({
			chatId: 'chat-1', expectedTags: ['ready'], tags: ['review'],
		});
		expect(store.pendingTagMutationChatIds.has('chat-1')).toBe(true);
		mutation.reject(new ApiError(503, 'Confirmation required', 'CHAT_TAG_SAVE_UNKNOWN'));
		await expect(pending).rejects.toMatchObject({ errorCode: 'CHAT_TAG_SAVE_UNKNOWN' });
		expect(store.pendingTagMutationChatIds.has('chat-1')).toBe(false);
		expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(true);

		recovery.resolve({ success: true, chatId: 'chat-1', tags: ['review'] });
		await vi.waitFor(() => expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(false));
		expect(store.byId['chat-1'].tags).toEqual(['review']);
	});

	it('coalesces durability recovery and rejects writers while confirmation is required', async () => {
		const recovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const recoverChatTags = vi.fn(() => recovery.promise);
		const unknown = new ApiError(503, 'Confirmation required', 'CHAT_TAG_SAVE_UNKNOWN');
		const replaceChatTags = vi.fn().mockRejectedValue(unknown);
		const fenced = new ChatSessionsStore({ replaceChatTags, recoverChatTags });
		fenced.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);
		await expect(fenced.replaceChatTags({
			chatId: 'chat-1', expectedTags: ['ready'], tags: ['review'],
		})).rejects.toBe(unknown);

		const first = fenced.recoverChatTags('chat-1');
		const second = fenced.recoverChatTags('chat-1');
		expect(recoverChatTags).toHaveBeenCalledTimes(1);
		await expect(fenced.applyChatTagDelta({
			chatId: 'chat-1', addTags: ['urgent'],
		})).rejects.toEqual(new ChatTagMutationBlockedError('durability'));
		recovery.resolve({ success: true, chatId: 'chat-1', tags: ['review'] });
		await Promise.all([first, second]);
	});

	it('does not use a list refresh to settle a newer durability outcome', async () => {
		const firstRecovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const secondRecovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const listRefresh = Promise.withResolvers<ChatListResponse>();
		const recoverChatTags = vi.fn()
			.mockReturnValueOnce(firstRecovery.promise)
			.mockReturnValueOnce(secondRecovery.promise);
		const listChats = vi.fn(() => listRefresh.promise);
		const store = new ChatSessionsStore({ listChats, recoverChatTags });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);
		const unknownOutcome = {
			status: 'unknown',
			errorCode: 'CHAT_TAG_SAVE_UNKNOWN',
			recoveryRequired: true,
		} as const;

		await store.observeCommandTagMutation('chat-1', unknownOutcome);
		const firstConfirmation = store.recoverChatTags('chat-1');
		const observeNewerOutcome = firstConfirmation.then(() =>
			store.observeCommandTagMutation('chat-1', unknownOutcome),
		);
		const retry = store.retryTagReconciliation('chat-1');
		const retryRejected = vi.fn();
		void retry.catch(retryRejected);

		firstRecovery.resolve({ success: true, chatId: 'chat-1', tags: ['review'] });
		await observeNewerOutcome;
		await flushMicrotasks();
		expect(retryRejected).toHaveBeenCalledWith(
			expect.objectContaining({ message: 'Saved tags could not be refreshed' }),
		);
		expect(listChats).toHaveBeenCalledTimes(1);
		expect(store.tagReconciliationKind('chat-1')).toBe('durability');

		listRefresh.resolve({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['review'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['review'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		secondRecovery.resolve({ success: true, chatId: 'chat-1', tags: ['review'] });
		await vi.waitFor(() => expect(store.tagReconciliationKind('chat-1')).toBeNull());
	});

	it('treats a transport failure after dispatch as an unknown tag outcome', async () => {
		const recovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const recoverChatTags = vi.fn(() => recovery.promise);
		const applyChatTagDelta = vi.fn().mockRejectedValue(new TypeError('Failed to fetch'));
		const store = new ChatSessionsStore({ applyChatTagDelta, recoverChatTags });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		await expect(store.applyChatTagDelta({
			chatId: 'chat-1', addTags: ['review'],
		})).rejects.toThrow('Failed to fetch');

		expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(true);
		expect(recoverChatTags).toHaveBeenCalledTimes(1);
		recovery.resolve({ success: true, chatId: 'chat-1', tags: ['review'] });
		await vi.waitFor(() => expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(false));
	});

	it('requires another recovery response after a newer unknown tag outcome', async () => {
		const firstRecovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const secondRecovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const secondMutation = Promise.withResolvers<never>();
		const recoverChatTags = vi.fn()
			.mockImplementationOnce(() => firstRecovery.promise)
			.mockImplementationOnce(() => secondRecovery.promise);
		const unknown = new ApiError(503, 'Confirmation required', 'CHAT_TAG_SAVE_UNKNOWN');
		const applyChatTagDelta = vi.fn()
			.mockRejectedValueOnce(unknown)
			.mockImplementationOnce(() => secondMutation.promise);
		const store = new ChatSessionsStore({ applyChatTagDelta, recoverChatTags });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		const first = store.applyChatTagDelta({ chatId: 'chat-1', addTags: ['alpha'] });
		const second = store.applyChatTagDelta({ chatId: 'chat-1', addTags: ['beta'] });
		await expect(first).rejects.toBe(unknown);
		secondMutation.reject(unknown);
		await expect(second).rejects.toBe(unknown);
		const confirmation = store.recoverChatTags('chat-1');

		firstRecovery.resolve({ success: true, chatId: 'chat-1', tags: ['alpha'] });
		await vi.waitFor(() => expect(recoverChatTags).toHaveBeenCalledTimes(2));
		expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(true);
		expect(store.byId['chat-1'].tags).toEqual(['ready']);

		secondRecovery.resolve({ success: true, chatId: 'chat-1', tags: ['beta'] });
		await confirmation;
		expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(false);
		expect(store.byId['chat-1'].tags).toEqual(['beta']);
	});

	it('allows an explicit confirmation retry after automatic recovery fails', async () => {
		const unknown = new ApiError(503, 'Confirmation required', 'CHAT_TAG_SAVE_UNKNOWN');
		const recoverChatTags = vi.fn()
			.mockRejectedValueOnce(new TypeError('Offline'))
			.mockResolvedValueOnce({ success: true, chatId: 'chat-1', tags: ['review'] });
		const applyChatTagDelta = vi.fn().mockRejectedValueOnce(unknown);
		const store = new ChatSessionsStore({ applyChatTagDelta, recoverChatTags });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		await expect(store.applyChatTagDelta({
			chatId: 'chat-1', addTags: ['review'],
		})).rejects.toBe(unknown);
		await flushMicrotasks();
		expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(true);

		await expect(store.recoverChatTags('chat-1')).resolves.toMatchObject({ tags: ['review'] });
		expect(recoverChatTags).toHaveBeenCalledTimes(2);
		expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(false);
	});

	it.each([
		{
			name: 'an untyped gateway failure',
			error: new ApiError(504, 'Gateway Timeout'),
		},
		{
			name: 'malformed successful JSON',
			error: new ApiMutationOutcomeUnknownError('The response was not valid JSON'),
		},
		{
			name: 'an invalid successful envelope',
			error: new ApiMutationOutcomeUnknownError('Invalid chat tag mutation response'),
		},
	])('fences writers and starts recovery after $name', async ({ error }) => {
		const recovery = Promise.withResolvers<{ success: true; chatId: string; tags: string[] }>();
		const recoverChatTags = vi.fn(() => recovery.promise);
		const applyChatTagDelta = vi.fn().mockRejectedValue(error);
		const replaceChatTags = vi.fn();
		const store = new ChatSessionsStore({ applyChatTagDelta, recoverChatTags, replaceChatTags });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		await expect(store.applyChatTagDelta({
			chatId: 'chat-1',
			addTags: ['review'],
		})).rejects.toBe(error);

		expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(true);
		expect(recoverChatTags).toHaveBeenCalledTimes(1);
		await expect(store.replaceChatTags({
			chatId: 'chat-1',
			expectedTags: ['ready'],
			tags: ['urgent'],
		})).rejects.toEqual(new ChatTagMutationBlockedError('durability'));
		expect(replaceChatTags).not.toHaveBeenCalled();
		expect(applyChatTagDelta).toHaveBeenCalledTimes(1);

		recovery.resolve({ success: true, chatId: 'chat-1', tags: ['review'] });
		await vi.waitFor(() => expect(store.tagRecoveryRequiredChatIds.has('chat-1')).toBe(false));
	});

	it('keeps the pending tag projection until every concurrent writer settles', async () => {
		const firstMutation = Promise.withResolvers<never>();
		const secondMutation = Promise.withResolvers<never>();
		const applyChatTagDelta = vi.fn()
			.mockImplementationOnce(() => firstMutation.promise)
			.mockImplementationOnce(() => secondMutation.promise);
		const store = new ChatSessionsStore({ applyChatTagDelta });
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);

		const first = store.applyChatTagDelta({ chatId: 'chat-1', addTags: ['alpha'] });
		const second = store.applyChatTagDelta({ chatId: 'chat-1', addTags: ['beta'] });
		expect(store.pendingTagMutationChatIds.has('chat-1')).toBe(true);
		firstMutation.reject(new Error('First failed'));
		await expect(first).rejects.toThrow('First failed');
		expect(store.pendingTagMutationChatIds.has('chat-1')).toBe(true);
		secondMutation.reject(new Error('Second failed'));
		await expect(second).rejects.toThrow('Second failed');
		expect(store.pendingTagMutationChatIds.has('chat-1')).toBe(false);
	});

	it('does not install an older tag response after newer server reconciliation', async () => {
		const mutation = Promise.withResolvers<{
			success: true;
			chatId: string;
			tags: string[];
			addedTags: string[];
			removedTags: string[];
		}>();
		const listChats = vi.fn().mockResolvedValue({
			sessions: [makeServerSession({ id: 'chat-1', tags: ['newer'] })],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([makeServerSession({ id: 'chat-1', tags: ['newer'] })]).map((session) => session.id),
			total: 1,
			lastSelectedChatId: null,
		});
		const store = new ChatSessionsStore({
			replaceChatTags: () => mutation.promise,
			listChats,
		});
		store.upsertFromServer([makeServerSession({ id: 'chat-1', tags: ['ready'] })]);
		const pending = store.replaceChatTags({
			chatId: 'chat-1', expectedTags: ['ready'], tags: ['older'],
		});
		store.upsertServerChat(makeServerSession({ id: 'chat-1', tags: ['newer'] }));
		mutation.resolve({
			success: true,
			chatId: 'chat-1',
			tags: ['older'],
			addedTags: ['older'],
			removedTags: ['ready'],
		});
		await pending;
		await vi.waitFor(() => expect(listChats).toHaveBeenCalled());
		expect(store.byId['chat-1'].tags).toEqual(['newer']);
	});

	it('preserves canonical chat fields when reconciling a delayed handoff projection', async () => {
		const listChats = vi.fn().mockResolvedValue({ sessions: [],
		workflowRuns: [],
		workflowRunsAvailable: true,
		sidebarOrder: [],
		total: 0, lastSelectedChatId: null });
		const store = new ChatSessionsStore({ listChats });
		store.upsertFromServer([makeServerSession({
			id: 'chat-1', title: 'Current title', tags: ['newer'], agentId: 'claude', model: 'sonnet',
		})]);

		store.reconcileAcceptedHandoffProjection(makeServerSession({
			id: 'chat-1', title: 'Stale title', tags: ['older'], agentId: 'codex', model: 'gpt-5.5',
		}));

		expect(store.byId['chat-1']).toMatchObject({
			title: 'Current title',
			tags: ['newer'],
			agentId: 'codex',
			model: 'gpt-5.5',
		});
		await vi.waitFor(() => expect(listChats).toHaveBeenCalledTimes(1));
	});

	it.each([
		{ sourceExecutor: '00000000-0000-4000-8000-000000000001', executorId: undefined, projectPath: '/local' },
		{ sourceExecutor: 'local', executorId: '00000000-0000-4000-8000-000000000001', projectPath: '/repo' },
	])('publishes the accepted handoff project binding before list refresh: $sourceExecutor', async ({ sourceExecutor, executorId, projectPath }) => {
		const refresh = Promise.withResolvers<ChatListResponse>();
		const store = new ChatSessionsStore({ listChats: () => refresh.promise });
		store.upsertFromServer([makeServerSession({ executorId: sourceExecutor, projectPath: '/repo' })]);
		const bindingChanged = vi.fn();
		const unsubscribe = store.onProjectPathChanged(bindingChanged);
		const accepted = makeServerSession({ executorId, projectPath, agentOwnershipEpoch: 'epoch-2' });
		try {
			store.reconcileAcceptedHandoffProjection(accepted);
			expect(store.byId['chat-1']).toMatchObject({
				executorId: executorId ?? 'local', projectPath, agentOwnershipEpoch: 'epoch-2',
			});
			expect(bindingChanged).toHaveBeenCalledExactlyOnceWith('chat-1', projectPath, executorId ?? 'local');
		} finally {
			refresh.resolve({ sessions: [accepted],
			workflowRuns: [],
			workflowRunsAvailable: true,
			sidebarOrder: ([accepted]).map((session) => session.id),
			total: 1, lastSelectedChatId: null });
			await store.quietRefreshChats();
			unsubscribe();
		}
	});

	it('generates a chat title from a message and patches local state', async () => {
		const store = new ChatSessionsStore();
		store.upsertFromServer([makeServerSession({ id: 'chat-1', title: 'Old Title' })]);
		mockGenerateChatTitle.mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			title: 'Generated Title',
		});

		await store.generateChatTitleFromMessage('chat-1', 'source message', 8);

		expect(mockGenerateChatTitle).toHaveBeenCalledWith({
			chatId: 'chat-1',
			message: 'source message',
			messageSeq: 8,
		});
		expect(store.byId['chat-1']?.title).toBe('Generated Title');
	});

	it('notifies when chat title generation fails', async () => {
		const notifyError = vi.fn();
		const store = new ChatSessionsStore({ notifyError });
		mockGenerateChatTitle.mockRejectedValue(new Error('title failed'));

		await store.generateChatTitleFromMessage('chat-1', 'source message');

		expect(mockGenerateChatTitle).toHaveBeenCalledWith({
			chatId: 'chat-1',
			message: 'source message',
		});
		expect(notifyError).toHaveBeenCalledWith('Failed to generate chat title.');
	});

	it('remembers selected chats through the server helper', async () => {
		const store = new ChatSessionsStore();
		mockSetLastSelectedChat.mockResolvedValue({ success: true, lastSelectedChatId: 'chat-1' });

		store.rememberSelectedChat('chat-1');
		await Promise.resolve();
		await Promise.resolve();

		expect(mockSetLastSelectedChat).toHaveBeenCalledWith('chat-1');
		expect(store.lastSelectedChatId).toBe('chat-1');
	});

	it('coalesces remembered selection writes while a write is in flight', async () => {
		const first = Promise.withResolvers<{ success: true; lastSelectedChatId: string | null }>();
		const second = Promise.withResolvers<{ success: true; lastSelectedChatId: string | null }>();
		const setLastSelected = vi
			.fn()
			.mockReturnValueOnce(first.promise)
			.mockReturnValueOnce(second.promise);
		const store = new ChatSessionsStore({ setLastSelectedChat: setLastSelected });

		store.rememberSelectedChat('chat-a');
		store.rememberSelectedChat('chat-b');
		store.rememberSelectedChat('chat-c');
		expect(setLastSelected).toHaveBeenCalledTimes(1);
		expect(setLastSelected).toHaveBeenCalledWith('chat-a');

		first.resolve({ success: true, lastSelectedChatId: 'chat-a' });
		await first.promise;
		await Promise.resolve();
		await Promise.resolve();

		expect(setLastSelected).toHaveBeenCalledTimes(2);
		expect(setLastSelected).toHaveBeenLastCalledWith('chat-c');
		second.resolve({ success: true, lastSelectedChatId: 'chat-c' });
		await second.promise;
		await Promise.resolve();

		expect(store.lastSelectedChatId).toBe('chat-c');
	});
});
