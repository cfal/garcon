import { describe, expect, it, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import RouterIntegrationHost from './RouterIntegrationHost.svelte';
import { chatRecord, createStores } from './router-stores';
import { WsConnection } from '$lib/ws/connection.svelte';
import { ChatProcessingReconciler } from '$lib/chat/sync/chat-processing-reconciler.svelte.js';
import { ConversationEvents } from '../conversation-events.js';
import ReconnectCoordinatorTestHost from '$lib/chat/sync/__tests__/ReconnectCoordinatorTestHost.svelte';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import { ConversationPanelRegistry } from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
import { ConversationLifecycleRegistry } from '$lib/chat/conversation/conversation-lifecycle-registry.svelte.js';
import { AssistantMessage } from '$shared/chat-types';
import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { getChatSnapshot } from '$lib/api/chats.js';
import { TS, RouterTestSocket, confirmHeartbeat, executionControl, rawMessage, transientFeed, chatSnapshot } from './router-fixtures';

vi.mock('$lib/api/chats.js', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/chats.js')>()),
	getChatSnapshot: vi.fn(),
}));

it('keeps a fork failure that arrives on the socket before the acceptance reply', async () => {
	const socket = new RouterTestSocket();
	vi.stubGlobal('WebSocket', class extends RouterTestSocket {
		constructor() { super(); return socket; }
	});
	const connection = new WsConnection();
	const stores = createStores();
	const lifecycles = new ConversationLifecycleRegistry({
		sessions: { processingPhase: () => null },
		processing: { addPresentation: () => () => {} },
		conversationUi: stores.conversationUi,
	});
	stores.lifecycles = lifecycles;
	const events = new ConversationEvents(connection);
	const view = render(RouterIntegrationHost, { stream: events, stores });
	const chatId = 'fork-target';
	const turnId = 'fork-turn';
	const pendingReply = lifecycles.trackTurnReply(chatId);
	const reply = Promise.withResolvers<string>();
	const applied = reply.promise.then((acceptedTurnId) =>
		pendingReply.apply({ status: 'accepted', chatId, turnId: acceptedTurnId }),
	);
	try {
		connection.connect('token');
		socket.open();
		socket.message({ type: 'agent-run-failed', chatId, turnId, error: 'Synthetic fork failure' });
		flushSync();
		expect(stores.panels.appendServerNotice).toHaveBeenCalledExactlyOnceWith(
			chatId, 'error', 'Synthetic fork failure',
		);
		reply.resolve(turnId);
		await expect(applied).resolves.toBe(false);
		expect(lifecycles.get(chatId)).toBeNull();
	} finally {
		pendingReply.dispose();
		view.unmount();
		events.destroy();
		lifecycles.destroy();
		connection.disconnect();
		vi.unstubAllGlobals();
	}
});

it.each(['stop', 'idle update', 'reconnect idle snapshot'] as const)(
	'does not revive an idle chat after a %s without a run terminal', (signal) => {
		const socket = new RouterTestSocket();
		vi.stubGlobal('WebSocket', class extends RouterTestSocket {
			constructor() { super(); return socket; }
		});
		const connection = new WsConnection();
		const sessions = {
			applyProcessingEvent: vi.fn(),
			processingPhase: () => null,
			reconcileProcessing: () => [],
		};
		const processing = new ChatProcessingReconciler(connection, sessions);
		const lifecycles = new ConversationLifecycleRegistry({
			sessions,
			processing,
			conversationUi: { clearTurnPermissionRequestsForChat: vi.fn() },
		});
		const stream = new ConversationEvents(connection);
		const view = render(RouterIntegrationHost, { stream, stores: createStores({ lifecycles }) });
		const chatId = 'pending-chat';
		const pendingReply = lifecycles.trackTurnReply(chatId);
		try {
			connection.connect('token');
			socket.open();
			if (signal === 'stop') {
				socket.message({ type: 'chat-session-stopped', chatId, intent: 'stop', outcome: 'interrupt-requested' });
			} else if (signal === 'idle update') {
				socket.message({ type: 'chat-processing-updated', chatId, phase: null });
			} else {
				socket.message({ type: 'reconnect-state', serverInstanceId: 'server-1',
					processing: { outcome: 'snapshot', chats: [] }, controlResults: [] });
			}
			expect(pendingReply.apply({ status: 'accepted', chatId, turnId: 'turn-1' })).toBe(false);
			expect(lifecycles.get(chatId)).toBeNull();
			const next = lifecycles.trackTurnReply(chatId);
			expect(next.apply({ status: 'accepted', chatId, turnId: 'turn-2' })).toBe(true);
			next.dispose();
		} finally {
			pendingReply.dispose();
			view.unmount();
			stream.destroy();
			lifecycles.destroy();
			processing.destroy();
			connection.disconnect();
			vi.unstubAllGlobals();
		}
	},
);

it.each(['start', 'resume', 'cold-start'] as const)(
	'keeps the same client state for the original and native refused %s socket sequences', (action) => {
		const chatId = 'chat-a';
		const turnId = 'refused-turn';
		const coldStart = action === 'cold-start';
		const error = coldStart ? 'Synthetic Codex refusal' : 'Synthetic Shell refusal';
		const running = { type: 'chat-processing-updated', chatId, phase: 'running' };
		const working = { type: 'chat-activity-updated', chatId, activityStatus: 'working' };
		const idle = { type: 'chat-processing-updated', chatId, phase: null };
		const failedActivity = { type: 'chat-activity-updated', chatId, activityStatus: 'error' };
		const terminal = { type: 'agent-run-failed', chatId, turnId, error };
		const rows = { type: 'chat-messages', chatId, transcriptViewId: 'generation-current', resendCandidates: [] };
		const inputOrdinal = coldStart ? 1 : 2;
		const prefix = [
			running, working,
			{ ...rows, firstOrdinal: inputOrdinal, lastOrdinal: inputOrdinal, messages: [
				rawMessage(inputOrdinal, { type: 'user-message', timestamp: TS, content: 'Synthetic refused input' }),
			] },
			working,
			{ ...rows, firstOrdinal: inputOrdinal + 1, lastOrdinal: inputOrdinal + 1, messages: [], turnId },
			...(coldStart ? [working] : []),
		];

		function replay(tail: Array<Record<string, unknown>>) {
			const socket = new RouterTestSocket();
			vi.stubGlobal('WebSocket', class extends RouterTestSocket {
				constructor() { super(); return socket; }
			});
			const connection = new WsConnection();
			const sessions = new ChatSessionsStore();
			sessions.byId = { [chatId]: chatRecord({ activityStatus: action === 'resume' ? 'complete' : null }) };
			sessions.selectedChatId = chatId;
			const overlays = new ConversationTranscriptOverlayStore();
			const conversationUi = new ConversationUiState();
			const processing = new ChatProcessingReconciler(connection, sessions);
			const lifecycles = new ConversationLifecycleRegistry({
				sessions, processing, conversationUi,
			});
			const stores = createStores({ sessions, conversationUi, lifecycles });
			stores.panels.appendServerNotice = (id, kind, content) => {
				overlays.appendServerNotice(id, kind, content);
			};
			stores.panels.removeChat = id => {
				overlays.remove(id);
				lifecycles.remove(id);
			};
			const events = new ConversationEvents(connection);
			const view = render(RouterIntegrationHost, { stream: events, stores });
			try {
				connection.connect('token');
				socket.open();
				for (const message of prefix) {
					socket.message(message);
					flushSync();
				}
				expect(lifecycles.get(chatId)?.phase).toBe('running');
				expect(lifecycles.get(chatId)?.loadingStatus).not.toBeNull();
				expect(sessions.byId[chatId]?.activityStatus).toBe('working');
				for (const message of tail) {
					socket.message(message);
					flushSync();
				}
				const lifecycle = lifecycles.get(chatId);
				return {
					exists: sessions.byId[chatId] !== undefined,
					phase: lifecycle?.phase ?? null,
					loading: lifecycle?.loadingStatus ?? null,
					activity: sessions.byId[chatId]?.activityStatus ?? null,
					processing: sessions.processingPhase(chatId),
					errors: overlays.viewFor(chatId)?.notices.map(({ noticeType, content }) => [noticeType, content]),
				};
			} finally {
				view.unmount();
				events.destroy();
				lifecycles.destroy();
				processing.destroy();
				connection.disconnect();
				vi.unstubAllGlobals();
			}
		}

		const deleted = { type: 'chat-session-deleted', chatId };
		const tails = {
			start: { original: [deleted, idle, terminal], native: [deleted, idle, terminal] },
			resume: {
				original: [failedActivity, idle, failedActivity, terminal, idle, failedActivity, idle, failedActivity],
				native: [failedActivity, idle, failedActivity, idle, failedActivity, terminal],
			},
			'cold-start': {
				original: [idle, failedActivity, terminal, deleted, idle],
				native: [idle, failedActivity, terminal, deleted],
			},
		};
		const original = replay(tails[action].original);
		const native = replay(tails[action].native);
		expect(native).toEqual(original);
		expect(native).toEqual({
			exists: action === 'resume',
			phase: action === 'resume' ? 'idle' : null,
			loading: null,
			activity: action === 'resume' ? 'error' : null,
			processing: null,
			errors: coldStart ? undefined : [['error', error]],
		});
	},
);

describe('ordered conversation socket pipeline', () => {
	const chatId = 'chat-b';
	const transcriptViewId = 'view';
	const finish = { type: 'agent-run-finished', chatId, turnId: 'turn-b', outcome: 'finished' };
	const notice = { type: 'chat-operational-notice', chatId, noticeType: 'info', content: 'notice', timestamp: TS };
	function rows(ordinal: number) {
		return {
			type: 'chat-messages', chatId, transcriptViewId, firstOrdinal: ordinal, lastOrdinal: ordinal,
			messages: [rawMessage(ordinal, { type: 'assistant-message', timestamp: TS, content: String(ordinal) })],
			resendCandidates: [],
		};
	}

	function setup() {
		const sockets: RouterTestSocket[] = [];
		vi.stubGlobal('WebSocket', class extends RouterTestSocket {
			constructor() { super(); sockets.push(this); }
		});
		const connection = new WsConnection();
		const sessions = new ChatSessionsStore();
		sessions.byId = { 'chat-a': chatRecord(), [chatId]: chatRecord({ id: chatId }) };
		sessions.selectedChatId = 'chat-a';
		vi.spyOn(sessions, 'quietRefreshChats').mockResolvedValue(undefined);
		const conversationUi = new ConversationUiState();
		const cache = new ChatTranscriptCache({ limit: 100 });
		for (const id of ['chat-a', chatId]) {
			cache.replace(id, transcriptViewId, [{ ordinal: 1, message: new AssistantMessage(TS, '1') }], 1, null);
		}
		const seen: number[] = [];
		const observe = () => { seen.push(cache.readAppliedCursor(chatId)?.lastOrdinal ?? -1); };
		const events = new ConversationEvents(connection);
		const processing = new ChatProcessingReconciler(connection, sessions);
		const apply = sessions.applyProcessingEvent.bind(sessions);
		vi.spyOn(sessions, 'applyProcessingEvent').mockImplementation((id, phase) => {
			if (id === chatId) observe();
			return apply(id, phase);
		});
		for (const type of ['chat-session-stopped', 'agent-run-finished', 'agent-run-failed',
			'chat-transcript-replaced'] as const) connection.onMessageType(type, observe);
		const remove = sessions.applyServerDeletion.bind(sessions);
		vi.spyOn(sessions, 'applyServerDeletion').mockImplementation(id => {
			if (id === chatId) observe();
			remove(id);
		});
		const lifecycle = new ConversationLifecycleRegistry({ sessions, processing, conversationUi });
		const panels = new ConversationPanelRegistry({
			cache, overlays: new ConversationTranscriptOverlayStore(), lifecycle, retainInactiveWindows: () => true,
			getSelectedChatId: () => 'chat-a', getComposerAnchorSurfaceId: () => null,
		});
		const stores = createStores({ sessions, conversationUi, lifecycles: lifecycle, panels });
		const mount = () => {
			const host = render(RouterIntegrationHost, { stream: events, stores });
			return () => host.unmount();
		};
		const open = () => {
			connection.connect('token');
			const socket = sockets.at(-1)!;
			socket.open();
			flushSync();
			return socket;
		};
		return { connection, sessions, conversationUi, cache, panels, lifecycle, seen, mount, open,
			close() {
				events.destroy();
				panels.destroy();
				lifecycle.destroy();
				processing.destroy();
				connection.disconnect();
				cache.flush();
				vi.unstubAllGlobals();
				vi.restoreAllMocks();
			},
		};
	}

	it.each([
		{ type: 'chat-processing-updated', chatId, phase: null },
		{ type: 'chat-session-stopped', chatId, intent: 'stop', outcome: 'interrupt-requested' },
		finish,
		{ type: 'agent-run-failed', chatId, turnId: 'turn-b', error: 'failure' },
		{ type: 'chat-transcript-replaced', chatId, previousTranscriptViewId: transcriptViewId, transcriptViewId: 'next', lastOrdinal: 3 },
		{ type: 'chat-session-deleted', chatId },
	])('commits background rows before $type', event => {
		const pipeline = setup();
		const unmount = pipeline.mount();
		const apply = vi.spyOn(pipeline.panels, 'applyCommittedBatch');
		try {
			const socket = pipeline.open();
			socket.message(notice);
			socket.message(rows(2));
			socket.message(rows(3));
			socket.message(event);
			flushSync();
			if (event.type === 'chat-session-deleted') {
				expect(pipeline.sessions.byId[chatId]).toBeUndefined();
				expect(pipeline.cache.get(chatId)).toBeNull();
				expect(pipeline.panels.overlayFor(chatId)).toBeNull();
			}
			expect(apply).toHaveBeenCalledOnce();
			expect(pipeline.seen).toEqual([3]);
		} finally { unmount(); pipeline.close(); }
	});

	it('drops late callbacks from a replaced socket before applying rows or ending a turn', () => {
		const pipeline = setup();
		const unmount = pipeline.mount();
		const reply = pipeline.lifecycle.trackTurnReply(chatId);
		try {
			const stale = pipeline.open().onmessage!;
			const current = pipeline.open();
			for (const frame of [rows(2), finish]) stale({ data: JSON.stringify(frame) });
			flushSync();
			expect(pipeline.seen).toEqual([]);
			expect(pipeline.cache.readAppliedCursor(chatId)?.lastOrdinal).toBe(1);
			current.message(rows(2));
			current.message(finish);
			expect(reply.apply({ status: 'accepted', chatId, turnId: 'turn-b' })).toBe(false);
			flushSync();
			expect(pipeline.cache.readAppliedCursor(chatId)?.lastOrdinal).toBe(2);
			expect(pipeline.seen).toHaveLength(1);
		} finally { reply.dispose(); unmount(); pipeline.close(); }
	});

	it('delivers rows and notices once per mount', () => {
		const pipeline = setup();
		const apply = vi.spyOn(pipeline.panels, 'applyCommittedBatch');
		const append = vi.spyOn(pipeline.panels, 'appendServerNotice');
		try {
			const socket = pipeline.open();
			for (const ordinal of [2, 3]) {
				const unmount = pipeline.mount();
				socket.message(rows(ordinal));
				socket.message({ ...notice, content: 'notice ' + ordinal });
				flushSync();
				unmount();
				expect(pipeline.cache.readAppliedCursor(chatId)?.lastOrdinal).toBe(ordinal);
				expect(apply).toHaveBeenCalledTimes(ordinal - 1);
				expect(append).toHaveBeenCalledTimes(ordinal - 1);
			}
		} finally { pipeline.close(); }
	});

	it('records a parked turn end while replay and socket confirmation are pending', async () => {
		const pipeline = setup();
		const { connection, panels, conversationUi, cache, lifecycle } = pipeline;
		const clock = vi.spyOn(performance, 'now').mockReturnValue(10);
		const show = (id: string) => {
			const descriptors = [{
				surfaceId: 'chat-view:window-main', chatId: id, windowId: 'window-main',
				presentation: 'window-main', snapshotAdmission: 'admitted',
			} as const];
			panels.prepareForReconcile(descriptors);
			panels.reconcile(descriptors);
		};
		show(chatId);
		show('chat-a');
		expect(panels.hasInactiveWindow(chatId)).toBe(true);
		const snapshot = vi.mocked(getChatSnapshot).mockReset().mockImplementation(async id => {
			const value = chatSnapshot(transcriptViewId);
			return { ...value, chat: { ...value.chat, id }, transientFeed: { ...value.transientFeed, chatId: id } };
		});
		const coordinator = render(ReconnectCoordinatorTestHost, { options: {
			ws: connection, panels, conversationUi,
			sessions: { selectedChatId: 'chat-a', refreshAfterReconnect: vi.fn(), confirmController: vi.fn() },
			getExecutionControl: async () => ({ control: executionControl('retired', 1, 'old') }),
			getBackgroundCursors: () => [{ chatId, transcriptViewId, lastOrdinal: 1 }],
			markBackgroundStale: vi.fn(),
		} });
		const unmount = pipeline.mount();
		let pending: ReturnType<typeof lifecycle.trackTurnReply> | undefined;
		const requests = (socket: RouterTestSocket) => socket.send.mock.calls.map(([raw]) =>
			JSON.parse(raw) as { type: string; clientRequestId: string; chatId?: string; afterOrdinal?: number });
		try {
			const first = pipeline.open();
			first.message({ type: 'reconnect-state', clientRequestId: requests(first)[0].clientRequestId,
				serverInstanceId: 'retired', processing: { outcome: 'snapshot', chats: [] }, controlResults: [] });
			await vi.waitFor(() => expect(conversationUi.isExecutionControlSocketInstanceConfirmed('retired')).toBe(true));
			pending = lifecycle.trackTurnReply(chatId);
			first.onclose?.(new CloseEvent('close'));
			flushSync();
			clock.mockReturnValue(20);
			const socket = pipeline.open();
			const respond = (id: string, after: number, through: number) => {
				const request = requests(socket).find(r => r.chatId === id && r.afterOrdinal === after)!;
				const last = Math.min(after + 1, through);
				socket.message({
					type: 'chat-subscribed', chatId: id, transcriptViewId, clientRequestId: request.clientRequestId,
					firstOrdinal: after + 1, lastOrdinal: last, throughOrdinal: through, nextAfterOrdinal: last,
					hasMore: last < through, messages: last === after ? [] : rows(last).messages, resendCandidates: [],
					transientFeed: { ...transientFeed(transcriptViewId), chatId: id },
				});
			};
			respond('chat-a', 1, 1);
			respond(chatId, 1, 3);
			await vi.waitFor(() => expect(requests(socket).some(r => r.afterOrdinal === 2)).toBe(true));
			clock.mockReturnValue(30);
			conversationUi.setExecutionControlFromRefresh('chat-a', executionControl('intermediate', 1, 'old'));
			const control = vi.spyOn(conversationUi, 'setExecutionControlFromLiveUpdate');
			const transient = vi.spyOn(conversationUi, 'applyTransientFeedMutation');
			socket.message({ type: 'chat-execution-control-updated', chatId: 'chat-a',
				control: executionControl('server-instance-1', 2, 'suspect') });
			socket.message({ type: 'chat-transient-feed-mutation', ...transientFeed(transcriptViewId, 2),
				chatId, mutation: { kind: 'clear-run', runId: 'run' } });
			socket.message(rows(4));
			socket.message(finish);
			expect(pending.apply({ status: 'accepted', chatId, turnId: 'turn-b' })).toBe(false);
			flushSync();
			expect(control).not.toHaveBeenCalled();
			expect(transient).not.toHaveBeenCalled();
			expect(cache.readAppliedCursor(chatId)?.lastOrdinal).toBe(2);
			expect(snapshot).not.toHaveBeenCalled();
			respond(chatId, 2, 3);
			await vi.waitFor(() => expect(cache.get(chatId)?.messages.map(row => row.ordinal)).toEqual([1, 2, 3, 4]));
			const query = requests(socket).find(r => r.type === 'reconnect-state-query')!;
			socket.message({ type: 'reconnect-state', clientRequestId: query.clientRequestId,
				serverInstanceId: 'server-instance-1', processing: { outcome: 'snapshot', chats: [] }, controlResults: [] });
			clock.mockReturnValue(40);
			await confirmHeartbeat(connection, socket, 'server-instance-1');
			await vi.waitFor(() => expect(snapshot.mock.calls.map(([id]) => id).sort()).toEqual(['chat-a', chatId]));
			expect(lifecycle.get(chatId)?.loadingStatus ?? null).toBeNull();
		} finally {
			pending?.dispose();
			unmount();
			coordinator.unmount();
			pipeline.close();
		}
	});
});
