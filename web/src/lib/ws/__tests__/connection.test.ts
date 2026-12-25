import { reloadReply } from './frame-fixture';
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { GARCON_WS_AUTH_PROTOCOL_PREFIX, GARCON_WS_PROTOCOL } from '$shared/ws-auth';
import type { ChatProcessingEntry, ChatProcessingPhase } from '$shared/chat-types';
import type { ChatSessionsPort } from '$lib/chat/sessions/chat-sessions-contract';
import { ChatProcessingReconciler } from '../chat-processing-reconciler.svelte';
import { WsConnection } from '../connection.svelte';
import type { WsMessageConsumer } from '../connection-types.js';
import { createDrainCursor } from '../drain';

vi.mock('$lib/api/client', () => ({
	getAuthToken: vi.fn(() => 'stored-token'),
}));

class MockWebSocket {
	static readonly CONNECTING = 0;
	static readonly OPEN = 1;
	static readonly CLOSING = 2;
	static readonly CLOSED = 3;

	readonly url: string;
	readonly protocols: string | string[] | undefined;
	readyState = MockWebSocket.CONNECTING;
	onopen: ((event: Event) => void) | null = null;
	onmessage: ((event: MessageEvent) => void) | null = null;
	onclose: ((event: CloseEvent) => void) | null = null;
	onerror: ((event: Event) => void) | null = null;
	send = vi.fn();
	close = vi.fn(() => {
		this.readyState = MockWebSocket.CLOSED;
	});

	constructor(url: string, protocols?: string | string[]) {
		this.url = url;
		this.protocols = protocols;
		mockSockets.push(this);
	}

	open(): void {
		this.readyState = MockWebSocket.OPEN;
		this.onopen?.(new Event('open'));
	}

	message(data: Record<string, unknown>): void {
		this.onmessage?.({ data: JSON.stringify(data) } as MessageEvent);
	}

	closeFromServer(): void {
		this.readyState = MockWebSocket.CLOSED;
		this.onclose?.(new CloseEvent('close'));
	}
}

let mockSockets: MockWebSocket[] = [];

async function flushPromises(): Promise<void> {
	await Promise.resolve();
	await Promise.resolve();
}

function lastSentPayload(socket: MockWebSocket): Record<string, unknown> {
	const raw = socket.send.mock.calls.at(-1)?.[0];
	if (typeof raw !== 'string') throw new Error('No socket payload was sent');
	return JSON.parse(raw) as Record<string, unknown>;
}

function processingHarness() {
	const phases = new Map<string, ChatProcessingPhase>();
	const order: string[] = [];
	const sessions = {
		applyProcessingEvent(chatId: string, phase: ChatProcessingPhase | null) {
			const previousPhase = phases.get(chatId) ?? null;
			if (phase === null) phases.delete(chatId);
			else phases.set(chatId, phase);
			order.push(`event:${String(phase)}`);
			return { chatId, previousPhase, phase };
		},
		processingPhase(chatId: string) {
			return phases.get(chatId) ?? null;
		},
		reconcileProcessing(entries: readonly ChatProcessingEntry[]) {
			const snapshot = new Map(entries.map((entry) => [entry.chatId, entry.phase]));
			const chatIds = new Set([...phases.keys(), ...snapshot.keys()]);
			const transitions = [...chatIds]
				.map((chatId) => ({
					chatId,
					previousPhase: phases.get(chatId) ?? null,
					phase: snapshot.get(chatId) ?? null,
				}))
				.filter((transition) => transition.previousPhase !== transition.phase);
			phases.clear();
			for (const [chatId, phase] of snapshot) phases.set(chatId, phase);
			order.push(`snapshot:${String(phases.get('chat-1') ?? null)}`);
			return transitions;
		},
	} satisfies Pick<
		ChatSessionsPort,
		'applyProcessingEvent' | 'processingPhase' | 'reconcileProcessing'
	>;
	return { sessions, order, phase: (chatId: string) => phases.get(chatId) ?? null };
}

describe('WsConnection', () => {
	let originalWebSocket: typeof WebSocket;

	beforeEach(() => {
		vi.useFakeTimers();
		vi.spyOn(Math, 'random').mockReturnValue(0);
		mockSockets = [];
		originalWebSocket = globalThis.WebSocket;
		vi.stubGlobal('WebSocket', MockWebSocket);
	});

	afterEach(() => {
		vi.useRealTimers();
		vi.restoreAllMocks();
		vi.stubGlobal('WebSocket', originalWebSocket);
	});

	it('opens a paired socket with primary authentication and discards late tickets before logging', () => {
		const connection = new WsConnection();
		connection.onConnectionChange((online) => {
			if (online)
				connection.sendMessage({ type: 'browser-preview-ticket-request', requestId: 'first' });
		});
		connection.connect('token');
		const primary = mockSockets[0];
		primary.open();
		expect(lastSentPayload(primary)).toEqual({
			type: 'browser-preview-ticket-request',
			requestId: 'first',
		});
		const parent = connection.browserPreviewParent!;
		parent.open('test');
		expect(mockSockets[1].url).toBe(`${primary.url.split('?')[0]}/browser-preview`);
		expect(mockSockets[1].protocols).toEqual([
			...(primary.protocols as string[]),
			'garcon-browser-preview.test',
		]);
		const listener = vi.fn();
		connection.onMessageType('browser-preview-ticket', listener);
		primary.message({ type: 'browser-preview-ticket', requestId: 'first', ticket: 'test' });
		expect(listener).toHaveBeenCalledOnce();
		expect(connection.messages).toEqual([]);
		connection.disconnect();
		expect(parent.isCurrent()).toBe(false);
	});

	it('probes only the current preview parent and shares an in-flight heartbeat', () => {
		const connection = new WsConnection();
		connection.connect('token');
		const first = mockSockets[0];
		first.open();
		const retired = connection.browserPreviewParent!;
		connection.connect('token');
		const current = mockSockets[1];
		current.open();
		retired.probeHeartbeat();
		expect(current.send).not.toHaveBeenCalled();
		connection.browserPreviewParent!.probeHeartbeat();
		connection.browserPreviewParent!.probeHeartbeat();
		expect(current.send).toHaveBeenCalledTimes(1);
		expect(lastSentPayload(current)).toMatchObject({ type: 'ws-ping' });
		expect(current.close).not.toHaveBeenCalled();
		connection.disconnect();
	});

	it('bounds a stalled drain without dropping pushes or corrupting its next read', () => {
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		const ws = new WsConnection();
		const drain = createDrainCursor(ws);
		const receive = vi.fn();
		const unsubscribe = ws.onMessageType('tickets-invalidated', receive);
		try {
			ws.connect('token');
			mockSockets[0].open();
			for (let revision = 1; revision <= 3000; revision++) {
				mockSockets[0].message({ type: 'tickets-invalidated', revision });
			}
			expect(receive).toHaveBeenCalledTimes(3000);
			expect(warning).toHaveBeenCalledWith(expect.stringContaining('buffer exceeded'));
			expect(ws.messages.length).toBeLessThan(3000);
			const retained = drain.drain().flatMap(({ data }) => data.type === 'tickets-invalidated' ? [data.revision] : []);
			expect(retained[0]).toBeGreaterThan(1);
			expect(retained.at(-1)).toBe(3000);
			expect(ws.messages).toHaveLength(0);

			unsubscribe();
			mockSockets[0].message({ type: 'tickets-invalidated', revision: 3001 });
			expect(receive).toHaveBeenCalledTimes(3000);
			expect(drain.drain().map(({ data }) => data.type === 'tickets-invalidated' && data.revision)).toEqual([3001]);
		} finally {
			drain.cleanup();
			ws.disconnect();
		}
	});

	it('retains each socket attempt start across delayed open events and correlated replies', async () => {
		const clock = vi.spyOn(performance, 'now').mockReturnValue(10);
		const connection = new WsConnection();
		const consume = vi.fn<WsMessageConsumer>(() => false);
		connection.addMessageConsumer(consume);
		try {
			connection.connect('token');
			clock.mockReturnValue(20);
			mockSockets[0].open();
			mockSockets[0].message({ type: 'api-providers-invalidated' });
			expect(consume).toHaveBeenLastCalledWith({ type: 'api-providers-invalidated' }, { connectionStartedAt: 10 });
			const reply = connection.sendRequest({ type: 'chat-reload', chatId: 'chat-1' });
			const request = lastSentPayload(mockSockets[0]);
			expect(request).not.toHaveProperty('connectionStartedAt');
			mockSockets[0].message(reloadReply(String(request.clientRequestId)));
			const { message, context } = await reply;
			expect(consume.mock.lastCall?.[0]).toBe(message);
			expect(consume.mock.lastCall?.[1]).toBe(context);
			expect(consume).toHaveBeenLastCalledWith(expect.objectContaining({ type: 'chat-reloaded' }), {
				connectionStartedAt: 10, requestStartedAt: 20,
			});

			clock.mockReturnValue(30);
			connection.connect('token');
			clock.mockReturnValue(40);
			mockSockets[1].open();
			mockSockets[1].message({ type: 'api-providers-invalidated' });
			expect(consume).toHaveBeenLastCalledWith({ type: 'api-providers-invalidated' }, { connectionStartedAt: 30 });
		} finally {
			connection.disconnect();
		}
	});

	it.each([4001, 4002])('pauses revoked sockets until auth recovery, code %s', async (code) => {
		const connection = new WsConnection();
		connection.onAuthFailure = vi.fn();
		connection.connect('old-token');
		const old = mockSockets[0];
		old.open();
		const staleOpen = old.onopen;
		old.onclose?.(new CloseEvent('close', { code }));
		expect(connection.onAuthFailure).toHaveBeenCalledWith('old-token', code);
		expect(connection.sendMessage({ type: 'ws-ping' })).toBe(false);
		window.dispatchEvent(new Event('online'));
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.advanceTimersByTimeAsync(30_000);
		expect(mockSockets).toHaveLength(1);
		connection.resumeForAuth('replacement');
		mockSockets[1].open();
		staleOpen?.(new Event('open'));
		expect(connection.isConnected).toBe(true);
		expect(connection.sendMessage({ type: 'ws-ping' })).toBe(true);
		expect(old.send).not.toHaveBeenCalled();
		connection.disconnect();
	});
	it('pauses an opaque upgrade failure until HTTP authentication is checked', () => {
		const connection = new WsConnection();
		connection.onAuthFailure = vi.fn();
		connection.connect('old-token');
		try {
			mockSockets[0].onclose?.(new CloseEvent('close', { code: 1006 }));
			expect(connection.onAuthFailure).toHaveBeenCalledWith('old-token', 1006);
			window.dispatchEvent(new Event('online'));
			expect(mockSockets).toHaveLength(1);
		} finally {
			connection.disconnect();
		}
	});

	it('recovers an authenticated socket lost in the background without waiting for HTTP auth', () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		const connection = new WsConnection();
		connection.onAuthFailure = vi.fn();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		try {
			visibilityState = 'hidden';
			document.dispatchEvent(new Event('visibilitychange'));
			socket.onclose?.(new CloseEvent('close', { code: 1006 }));
			expect(connection.onAuthFailure).not.toHaveBeenCalled();
			expect(connection.isConnected).toBe(false);
			expect(mockSockets).toHaveLength(1);
			visibilityState = 'visible';
			document.dispatchEvent(new Event('visibilitychange'));
			expect(mockSockets).toHaveLength(2);
		} finally {
			connection.disconnect();
		}
	});
	it('retains reconnect backoff when HTTP authentication succeeds but WebSocket upgrades fail', async () => {
		const connection = new WsConnection();
		connection.onAuthFailure = () => connection.retryAfterAuthProbe();
		connection.connect('current-token');
		try {
			for (let attempt = 1; attempt <= 4; attempt++) {
				mockSockets.at(-1)!.onclose?.(new CloseEvent('close', { code: 1006 }));
				expect(mockSockets).toHaveLength(attempt);
				expect(connection.connectionStatus.reconnectAttempt).toBe(attempt);
				const delay = connection.connectionStatus.nextRetryAt! - Date.now();
				expect(delay).toBeGreaterThan(0);
				await vi.advanceTimersByTimeAsync(delay);
				expect(mockSockets).toHaveLength(attempt + 1);
			}
		} finally {
			connection.disconnect();
		}
	});

	it('closes a connecting socket before opening a replacement', () => {
		const connection = new WsConnection();

		connection.connect('first-token');
		const first = mockSockets[0];
		connection.connect('second-token');
		const second = mockSockets[1];

		expect(first.close).toHaveBeenCalledOnce();
		expect(first.onopen).toBeNull();
		expect(second.url).not.toContain('second-token');
		expect(new URL(second.url).searchParams.has('token')).toBe(false);
		expect(second.protocols).toEqual([
			GARCON_WS_PROTOCOL,
			`${GARCON_WS_AUTH_PROTOCOL_PREFIX}second-token`,
		]);

		first.open();
		expect(connection.isConnected).toBe(false);

		second.open();
		expect(connection.isConnected).toBe(true);

		expect(connection.sendMessage({ type: 'ping' })).toBe(true);
		expect(first.send).not.toHaveBeenCalled();
		expect(second.send).toHaveBeenCalledWith(JSON.stringify({ type: 'ping' }));

		connection.disconnect();
	});

	it('ignores stale socket handlers captured before reconnect', () => {
		const connection = new WsConnection();

		connection.connect('first-token');
		const first = mockSockets[0];
		const staleOpen = first.onopen;
		const staleMessage = first.onmessage;
		const staleClose = first.onclose;

		connection.connect('second-token');
		const second = mockSockets[1];

		staleOpen?.(new Event('open'));
		staleMessage?.({ data: JSON.stringify({ type: 'stale' }) } as MessageEvent);
		staleClose?.(new CloseEvent('close'));

		expect(connection.isConnected).toBe(false);
		expect(connection.messages).toEqual([]);

		vi.advanceTimersByTime(3000);
		expect(mockSockets).toHaveLength(2);

		second.open();
		expect(connection.isConnected).toBe(true);

		connection.disconnect();
	});

	it('stores messages behind the reactive version counter', () => {
		const connection = new WsConnection();

		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		socket.message({ type: 'chat-list-refresh-requested', reason: 'metadata-repaired', chatId: null });

		expect(connection.messageVersion).toBe(1);
		expect(connection.messages).toHaveLength(1);
		expect(connection.messages[0].data).toEqual({ type: 'chat-list-refresh-requested', reason: 'metadata-repaired', chatId: null });

		connection.disconnect();
	});

	it('routes consumed terminal messages outside the retained event log', () => {
		const connection = new WsConnection();
		const terminalMessages: Record<string, unknown>[] = [];
		const removeConsumer = connection.addMessageConsumer((data) => {
			if (data.type !== 'terminal-output') return false;
			terminalMessages.push(data);
			return true;
		});
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		socket.message({
			type: 'terminal-output',
			terminalId: 'terminal-1',
			sequence: 1,
			data: 'ok',
		});

		expect(terminalMessages).toHaveLength(1);
		expect(connection.messages).toHaveLength(0);
		expect(connection.messageVersion).toBe(0);

		removeConsumer();
		socket.message({
			type: 'terminal-output',
			terminalId: 'terminal-1',
			sequence: 2,
			data: 'next',
		});
		expect(connection.messages).toHaveLength(1);
		connection.disconnect();
	});

	it('isolates a throwing message consumer and continues normal routing', () => {
		const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const connection = new WsConnection();
		connection.addMessageConsumer(() => {
			throw new Error('consumer failed');
		});
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		socket.message({ type: 'chat-list-refresh-requested', reason: 'metadata-repaired', chatId: null });

		expect(consoleError).toHaveBeenCalledWith(
			'WebSocket message consumer failed:',
			expect.any(Error),
		);
		expect(connection.messages).toHaveLength(1);
		connection.disconnect();
	});

	it('publishes each current connection transition once', () => {
		const connection = new WsConnection();
		const transitions: boolean[] = [];
		connection.onConnectionChange((connected) => transitions.push(connected));
		connection.connect('token');
		const first = mockSockets[0];
		const staleClose = first.onclose;
		first.open();

		connection.connect('replacement-token');
		staleClose?.(new CloseEvent('close'));
		mockSockets[1].open();

		expect(transitions).toEqual([true, false, true]);
		connection.disconnect();
		expect(transitions).toEqual([true, false, true, false]);
	});

	it('publishes connection status transitions', () => {
		vi.setSystemTime(1_000);
		const connection = new WsConnection();

		expect(connection.connectionStatus.phase).toBe('idle');

		connection.connect('token');

		expect(connection.connectionStatus).toMatchObject({
			phase: 'connecting',
			reason: 'initial-connect',
			episodeId: 0,
			reconnectAttempt: 0,
			nextRetryAt: null,
		});

		const socket = mockSockets[0];
		socket.open();

		expect(connection.connectionStatus).toMatchObject({
			phase: 'connected',
			reason: null,
			reconnectAttempt: 0,
			nextRetryAt: null,
			lastConnectedAt: 1_000,
		});

		vi.setSystemTime(2_000);
		socket.closeFromServer();

		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'socket-close',
			episodeId: 1,
			reconnectAttempt: 1,
			lastDisconnectedAt: 2_000,
			nextRetryAt: 2_250,
		});

		connection.disconnect();
		expect(connection.connectionStatus.phase).toBe('destroyed');
	});

	it('sends application heartbeats and accepts matching pongs', async () => {
		const connection = new WsConnection();
		const snapshotSources: Array<string | undefined> = [];
		const requestStarts: Array<number | undefined> = [];
		connection.addMessageConsumer((data, context) => {
			if (data.type === 'ws-pong') {
				snapshotSources.push(context.processingSnapshotSource);
				requestStarts.push(context.requestStartedAt);
			}
			return false;
		});

		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		await vi.advanceTimersByTimeAsync(15_000);

		const ping = lastSentPayload(socket);
		expect(ping).toMatchObject({ type: 'ws-ping' });
		expect(typeof ping.clientRequestId).toBe('string');
		expect(typeof ping.sentAt).toBe('number');
		expect(ping).not.toHaveProperty('requestStartedAt');
		const requestStartedAt = performance.now();
		await vi.advanceTimersByTimeAsync(1_000);

		socket.message({
			type: 'ws-pong',
			clientRequestId: ping.clientRequestId,
			sentAt: ping.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: { outcome: 'snapshot', chats: [] },
		});
		await flushPromises();

		expect(connection.isConnected).toBe(true);
		expect(mockSockets).toHaveLength(1);
		expect(snapshotSources).toEqual(['heartbeat']);
		expect(requestStarts).toEqual([requestStartedAt]);

		connection.disconnect();
	});

	it('applies synchronous consumers before resolving a processing probe', async () => {
		const connection = new WsConnection();
		const order: string[] = [];
		connection.addMessageConsumer((data, context) => {
			if (data.type === 'ws-pong') {
				order.push(`consumer:${context.processingSnapshotSource}`);
			}
			return false;
		});
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		const probe = connection.requestProcessingSnapshot().then((result) => {
			order.push('resolved');
			return result;
		});
		const ping = lastSentPayload(socket);
		socket.message({
			type: 'ws-pong',
			clientRequestId: ping.clientRequestId,
			sentAt: ping.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: {
				outcome: 'snapshot',
				chats: [{ chatId: 'chat-1', phase: 'stopping' }],
			},
		});

		await expect(probe).resolves.toEqual({
			outcome: 'snapshot',
			chats: [{ chatId: 'chat-1', phase: 'stopping' }],
		});
		expect(order).toEqual(['consumer:stop-probe', 'resolved']);
		connection.disconnect();
	});

	it('sends a fresh processing probe while a scheduled heartbeat is pending', async () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		await vi.advanceTimersByTimeAsync(16_500);
		const heartbeat = lastSentPayload(socket);
		const probe = connection.requestProcessingSnapshot();
		const fresh = lastSentPayload(socket);

		expect(fresh.clientRequestId).not.toBe(heartbeat.clientRequestId);
		expect(socket.send).toHaveBeenCalledTimes(2);

		socket.message({
			type: 'ws-pong',
			clientRequestId: fresh.clientRequestId,
			sentAt: fresh.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: { outcome: 'snapshot', chats: [] },
		});
		await expect(probe).resolves.toEqual({ outcome: 'snapshot', chats: [] });
		connection.disconnect();
	});

	it('sends an explicit processing probe while the document is hidden', async () => {
		vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		const probe = connection.requestProcessingSnapshot();
		const ping = lastSentPayload(socket);
		expect(ping).toMatchObject({ type: 'ws-ping' });

		socket.message({
			type: 'ws-pong',
			clientRequestId: ping.clientRequestId,
			sentAt: ping.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: { outcome: 'snapshot', chats: [] },
		});
		await expect(probe).resolves.toEqual({ outcome: 'snapshot', chats: [] });
		connection.disconnect();
	});

	it.each(['success', 'error'])('delivers a same-id push before reload %s', async (result) => {
		const connection = new WsConnection();
		onTestFinished(() => connection.disconnect());
		const listener = vi.fn();
		connection.onMessageType('chat-messages', listener);
		const consume = vi.fn<WsMessageConsumer>(() => false);
		connection.addMessageConsumer(consume);
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		const request = connection.sendProgressRequest(
			{ type: 'chat-reload', chatId: 'chat-1' },
			{ type: 'chat-reload-progress', idleTimeoutMs: 5000, onProgress: vi.fn() },
		);
		const { clientRequestId } = request;
		const settled = vi.fn();
		void request.response.then(settled, settled);
		socket.message({
			type: 'chat-messages', clientRequestId, chatId: 'chat-1', transcriptViewId: 'view',
			firstOrdinal: 1, lastOrdinal: 1, resendCandidates: [],
			messages: [{ ordinal: 1, message: { type: 'assistant-message', timestamp: '2026-06-17T00:00:00.000Z', content: 'row' } }],
		});
		await flushPromises();
		expect(listener).toHaveBeenCalledOnce();
		expect(listener.mock.calls[0][0]).toBe(connection.messages[0].data);
		expect(listener.mock.calls[0][1]).toBe(connection.messages[0].context);
		expect(connection.messages[0].context).toEqual({
			connectionStartedAt: expect.any(Number),
		});
		socket.message({
			type: 'ws-pong', clientRequestId, sentAt: 1, serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'instance', processing: { outcome: 'snapshot', chats: [] },
		});
		await flushPromises();
		expect(connection.messages[1].context).toEqual({ connectionStartedAt: expect.any(Number) });
		expect(consume.mock.calls.map(([, context]) => context)).toEqual([
			{ connectionStartedAt: expect.any(Number) },
			{ connectionStartedAt: expect.any(Number) },
		]);
		expect(settled).not.toHaveBeenCalled();
		if (result === 'success') {
			socket.message(reloadReply(clientRequestId));
			await expect(request.response).resolves.toMatchObject({ message: { type: 'chat-reloaded' } });
		} else {
			socket.message({
				type: 'client-request-error', clientRequestId, requestType: 'chat-subscribe',
				code: 'REQUEST_CANCELLED', message: 'Reload cancelled', retryable: true,
			});
			await expect(request.response).rejects.toMatchObject({ code: 'REQUEST_CANCELLED' });
		}
		expect(consume.mock.lastCall?.[1]).toEqual({
			connectionStartedAt: expect.any(Number), requestStartedAt: expect.any(Number),
		});
		expect(connection.messages).toHaveLength(2);
	});

	it.each([true, false])('stops delivery at the first claiming consumer (claim=%s)', (claim) => {
		const connection = new WsConnection();
		onTestFinished(() => connection.disconnect());
		const first = vi.fn(() => claim);
		const second = vi.fn(() => false);
		const listener = vi.fn();
		connection.addMessageConsumer(first);
		connection.addMessageConsumer(second);
		connection.onMessageType('chat-list-refresh-requested', listener);
		connection.connect('token');
		mockSockets[0].open();
		mockSockets[0].message({ type: 'chat-list-refresh-requested', reason: 'metadata-repaired', chatId: null });
		expect(first).toHaveBeenCalledOnce();
		expect(second).toHaveBeenCalledTimes(claim ? 0 : 1);
		expect(listener).toHaveBeenCalledTimes(claim ? 0 : 1);
		expect(connection.messages).toHaveLength(claim ? 0 : 1);
	});

	it.each(['ws-pong', 'unknown', undefined])('rejects invalid correlated %s before delivery', async (type) => {
		const connection = new WsConnection();
		onTestFinished(() => connection.disconnect());
		const consumer = vi.fn(() => false);
		const listener = vi.fn();
		const diagnostic = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		connection.addMessageConsumer(consumer);
		connection.onMessageType('ws-pong', listener);
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		const probe = connection.requestProcessingSnapshot();
		socket.message({ type, clientRequestId: lastSentPayload(socket).clientRequestId });
		await expect(probe).rejects.toThrow();
		expect(diagnostic).toHaveBeenCalledOnce();
		expect(consumer).not.toHaveBeenCalled();
		expect(listener).not.toHaveBeenCalled();
		expect(connection.messages).toHaveLength(0);
	});

	it('drops invalid pushes and stale socket frames before every receiver', async () => {
		const connection = new WsConnection();
		onTestFinished(() => connection.disconnect());
		const consumer = vi.fn(() => false);
		const listener = vi.fn();
		const diagnostic = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		connection.addMessageConsumer(consumer);
		connection.onMessageType('ws-pong', listener);
		connection.connect('token');
		mockSockets[0].open();
		const stale = mockSockets[0].onmessage;
		connection.connect('token');
		const socket = mockSockets[1];
		socket.open();
		const probe = connection.requestProcessingSnapshot();
		const settled = vi.fn();
		void probe.then(settled, settled);
		const pong = {
			...lastSentPayload(socket), type: 'ws-pong', serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'instance', processing: { outcome: 'snapshot', chats: [] },
		};
		stale?.(new MessageEvent('message', { data: JSON.stringify(pong) }));
		for (const type of ['ws-pong', 'unknown', 'browser-preview-ticket']) {
			socket.message({ type, content: 'private text' });
		}
		socket.onmessage?.(new MessageEvent('message', { data: '"private text"' }));
		socket.onmessage?.(new MessageEvent('message', { data: 'private text' }));
		await flushPromises();
		expect(settled).not.toHaveBeenCalled();
		expect(diagnostic).toHaveBeenCalledTimes(5);
		expect(JSON.stringify(diagnostic.mock.calls)).not.toContain('private text');
		expect(consumer).not.toHaveBeenCalled();
		expect(listener).not.toHaveBeenCalled();
		expect(connection.messages).toHaveLength(0);
		socket.message(pong);
		await probe;
	});

	it('reduces phase events and correlated snapshots in same-socket receipt order', async () => {
		const connection = new WsConnection();
		const processing = processingHarness();
		const reconciler = new ChatProcessingReconciler(connection, processing.sessions);
		const info = vi.spyOn(console, 'info').mockImplementation(() => undefined);
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		socket.message({
			type: 'chat-processing-updated',
			chatId: 'chat-1',
			phase: 'running',
		});
		const listener = vi.fn();
		connection.onMessageType('ws-pong', listener);
		const probe = connection.requestProcessingSnapshot();
		const ping = lastSentPayload(socket);
		socket.message({
			type: 'ws-pong',
			clientRequestId: ping.clientRequestId,
			sentAt: ping.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: { outcome: 'snapshot', chats: [] },
		});
		expect(processing.order).toEqual(['event:running', 'snapshot:null']);
		await probe;
		expect(listener).not.toHaveBeenCalled();
		expect(connection.messages).toHaveLength(0);
		socket.message({
			type: 'chat-processing-updated',
			chatId: 'chat-1',
			phase: 'running',
		});

		expect(processing.order).toEqual(['event:running', 'snapshot:null', 'event:running']);
		expect(processing.phase('chat-1')).toBe('running');
		info.mockRestore();
		reconciler.destroy();
		connection.disconnect();
	});

	it('rejects a malformed processing probe response without mutating processing state', async () => {
		const connection = new WsConnection();
		const processing = processingHarness();
		const reconciler = new ChatProcessingReconciler(connection, processing.sessions);
		const protocolError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		const probe = connection.requestProcessingSnapshot();
		const ping = lastSentPayload(socket);
		socket.message({
			type: 'ws-pong',
			clientRequestId: ping.clientRequestId,
			sentAt: ping.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: {
				outcome: 'snapshot',
				chats: [{ chatId: 'chat-1', phase: 'unknown' }],
			},
		});

		await expect(probe).rejects.toThrow('Malformed processing snapshot response');
		expect(processing.order).toEqual([]);
		expect(protocolError).toHaveBeenCalledWith(
			'[ws-events] Invalid frame', 'ws-pong', 'Malformed processing snapshot response',
		);
		protocolError.mockRestore();
		reconciler.destroy();
		connection.disconnect();
	});

	it('rejects a pong without an instance identity before applying processing', async () => {
		const connection = new WsConnection();
		const processing = processingHarness();
		const reconciler = new ChatProcessingReconciler(connection, processing.sessions);
		const protocolError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		const probe = connection.requestProcessingSnapshot();
		const ping = lastSentPayload(socket);
		socket.message({
			type: 'ws-pong',
			clientRequestId: ping.clientRequestId,
			sentAt: ping.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			processing: {
				outcome: 'snapshot',
				chats: [{ chatId: 'chat-1', phase: 'running' }],
			},
		});

		await expect(probe).rejects.toThrow('Malformed processing snapshot response');
		expect(processing.order).toEqual([]);
		protocolError.mockRestore();
		reconciler.destroy();
		connection.disconnect();
	});

	it('pauses heartbeats while hidden and probes immediately when the document becomes visible', async () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		const connection = new WsConnection();
		const snapshotSources: Array<string | undefined> = [];
		connection.addMessageConsumer((data, context) => {
			if (data.type === 'ws-pong') {
				snapshotSources.push(context.processingSnapshotSource);
			}
			return false;
		});

		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		visibilityState = 'hidden';
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.advanceTimersByTimeAsync(20_000);
		expect(socket.send).not.toHaveBeenCalled();

		visibilityState = 'visible';
		document.dispatchEvent(new Event('visibilitychange'));
		const ping = lastSentPayload(socket);
		expect(ping).toMatchObject({ type: 'ws-ping' });
		socket.message({
			type: 'ws-pong',
			clientRequestId: ping.clientRequestId,
			sentAt: ping.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: { outcome: 'snapshot', chats: [] },
		});
		await flushPromises();
		expect(snapshotSources).toEqual(['visibility']);

		connection.disconnect();
	});

	it('keeps a healthy socket through overlapping online and visibility resume events', async () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		try {
			window.dispatchEvent(new Event('online'));
			document.dispatchEvent(new Event('visibilitychange'));
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			expect(socket.close).not.toHaveBeenCalled();
			expect(mockSockets).toHaveLength(1);
			expect(socket.send).toHaveBeenCalledTimes(1);
			const ping = lastSentPayload(socket);
			socket.message({
				type: 'ws-pong',
				clientRequestId: ping.clientRequestId,
				sentAt: ping.sentAt,
				serverTime: '2026-10-22T00:00:00.000Z',
				serverInstanceId: 'server-instance-test',
				processing: { outcome: 'snapshot', chats: [] },
			});
			await vi.advanceTimersByTimeAsync(1_500);
			expect(connection.isConnected).toBe(true);
			expect(mockSockets).toHaveLength(1);
		} finally {
			connection.disconnect();
		}
	});

	it('replaces a silently dead socket within 1.5 seconds of foregrounding', async () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		try {
			visibilityState = 'hidden';
			document.dispatchEvent(new Event('visibilitychange'));
			await vi.advanceTimersByTimeAsync(30_000);
			visibilityState = 'visible';
			document.dispatchEvent(new Event('visibilitychange'));
			await vi.advanceTimersByTimeAsync(1_499);
			expect(socket.close).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			expect(socket.close).toHaveBeenCalledOnce();
			expect(mockSockets).toHaveLength(2);
			expect(connection.connectionStatus.reason).toBe('heartbeat-timeout');
		} finally {
			connection.disconnect();
		}
	});

	it('keeps a resumed socket that receives traffic while its pong is delayed', async () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		try {
			document.dispatchEvent(new Event('visibilitychange'));
			await vi.advanceTimersByTimeAsync(1_000);
			socket.message({ type: 'api-providers-invalidated' });
			await vi.advanceTimersByTimeAsync(500);
			expect(socket.close).not.toHaveBeenCalled();
			expect(connection.isConnected).toBe(true);
			await vi.advanceTimersByTimeAsync(15_000);
			expect(socket.send).toHaveBeenCalledTimes(2);
		} finally {
			connection.disconnect();
		}
	});

	it('probes a socket restored from the back-forward cache without a visibility event', () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		try {
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: false }));
			expect(socket.send).not.toHaveBeenCalled();
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			expect(lastSentPayload(socket)).toMatchObject({ type: 'ws-ping' });
			expect(socket.close).not.toHaveBeenCalled();
		} finally {
			connection.disconnect();
		}
	});

	it('ignores an expired resume probe after hiding again', async () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		try {
			document.dispatchEvent(new Event('visibilitychange'));
			visibilityState = 'hidden';
			document.dispatchEvent(new Event('visibilitychange'));
			await vi.advanceTimersByTimeAsync(1_500);
			expect(socket.close).not.toHaveBeenCalled();
			visibilityState = 'visible';
			document.dispatchEvent(new Event('visibilitychange'));
			expect(socket.send).toHaveBeenCalledTimes(2);
		} finally {
			connection.disconnect();
		}
	});

	it('ignores an in-flight heartbeat timeout after the document is hidden', async () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		const connection = new WsConnection();

		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		await vi.advanceTimersByTimeAsync(15_000);
		expect(lastSentPayload(socket)).toMatchObject({ type: 'ws-ping' });

		visibilityState = 'hidden';
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.advanceTimersByTimeAsync(6_000);
		await flushPromises();

		expect(connection.isConnected).toBe(true);
		expect(mockSockets).toHaveLength(1);

		visibilityState = 'visible';
		document.dispatchEvent(new Event('visibilitychange'));
		expect(socket.send).toHaveBeenCalledTimes(2);

		connection.disconnect();
	});

	it('forces reconnect when two consecutive heartbeat pongs are not received', async () => {
		const connection = new WsConnection();

		connection.connect('token');
		const first = mockSockets[0];
		first.open();

		await vi.advanceTimersByTimeAsync(15_000);
		expect(lastSentPayload(first)).toMatchObject({ type: 'ws-ping' });
		const firstPing = lastSentPayload(first).clientRequestId;

		await vi.advanceTimersByTimeAsync(6_000);
		await flushPromises();

		expect(first.close).not.toHaveBeenCalled();
		expect(lastSentPayload(first)).toMatchObject({ type: 'ws-ping' });
		expect(lastSentPayload(first).clientRequestId).not.toBe(firstPing);

		await vi.advanceTimersByTimeAsync(6_000);
		await flushPromises();

		expect(first.close).toHaveBeenCalledOnce();
		expect(connection.isConnected).toBe(false);
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'heartbeat-timeout',
		});
		expect(mockSockets).toHaveLength(2);
		expect(mockSockets[1].url).not.toContain('stored-token');
		expect(mockSockets[1].protocols).toEqual([
			GARCON_WS_PROTOCOL,
			`${GARCON_WS_AUTH_PROTOCOL_PREFIX}stored-token`,
		]);

		connection.disconnect();
	});

	it('keeps the socket when the retry after a missed pong is answered', async () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		await vi.advanceTimersByTimeAsync(15_000);
		await vi.advanceTimersByTimeAsync(6_000);
		await flushPromises();
		const retry = lastSentPayload(socket);
		expect(retry).toMatchObject({ type: 'ws-ping' });
		socket.message({
			type: 'ws-pong',
			clientRequestId: retry.clientRequestId,
			sentAt: retry.sentAt,
			serverTime: '2026-06-17T00:00:00.000Z',
			serverInstanceId: 'server-instance-test',
			processing: { outcome: 'snapshot', chats: [] },
		});
		await flushPromises();
		await vi.advanceTimersByTimeAsync(6_000);
		await flushPromises();

		expect(socket.close).not.toHaveBeenCalled();
		expect(connection.isConnected).toBe(true);
		expect(mockSockets).toHaveLength(1);
		connection.disconnect();
	});

	it('treats inbound terminal frames as liveness while a pong is delayed', async () => {
		vi.setSystemTime(0);
		const connection = new WsConnection();
		connection.addMessageConsumer((data) => data.type === 'terminal-output');
		connection.connect('token');
		const first = mockSockets[0];
		first.open();

		await vi.advanceTimersByTimeAsync(15_000);
		expect(lastSentPayload(first)).toMatchObject({ type: 'ws-ping' });
		await vi.advanceTimersByTimeAsync(5_000);
		first.message({
			type: 'terminal-output',
			terminalId: 'terminal-1',
			sequence: 1,
			data: 'alive',
		});
		await vi.advanceTimersByTimeAsync(1_000);
		await flushPromises();

		expect(connection.isConnected).toBe(true);
		expect(mockSockets).toHaveLength(1);

		await vi.advanceTimersByTimeAsync(27_000);
		await flushPromises();
		expect(first.close).toHaveBeenCalledOnce();
		expect(mockSockets).toHaveLength(2);
		connection.disconnect();
	});

	it('retries an established socket quickly, then backs off repeated failures', async () => {
		vi.setSystemTime(1_000);
		const connection = new WsConnection();

		connection.connect('token');
		const first = mockSockets[0];
		first.open();

		await vi.advanceTimersByTimeAsync(15_000);
		expect(lastSentPayload(first)).toMatchObject({ type: 'ws-ping' });

		first.closeFromServer();
		await flushPromises();

		expect(connection.isConnected).toBe(false);
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'socket-close',
			reconnectAttempt: 1,
			nextRetryAt: 16_250,
		});
		expect(mockSockets).toHaveLength(1);

		await vi.advanceTimersByTimeAsync(249);
		expect(mockSockets).toHaveLength(1);

		await vi.advanceTimersByTimeAsync(1);
		expect(mockSockets).toHaveLength(2);

		mockSockets[1].closeFromServer();
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'socket-close',
			reconnectAttempt: 2,
			nextRetryAt: 17_050,
		});

		await vi.advanceTimersByTimeAsync(799);
		expect(mockSockets).toHaveLength(2);

		await vi.advanceTimersByTimeAsync(1);
		expect(mockSockets).toHaveLength(3);

		connection.disconnect();
	});

	it('keeps retry progression when a reconnect opens but closes before becoming stable', async () => {
		const connection = new WsConnection();

		connection.connect('token');
		mockSockets[0].open();
		mockSockets[0].closeFromServer();

		await vi.advanceTimersByTimeAsync(250);
		mockSockets[1].open();
		expect(connection.connectionStatus.reconnectAttempt).toBe(1);

		await vi.advanceTimersByTimeAsync(9_999);
		mockSockets[1].closeFromServer();
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reconnectAttempt: 2,
		});

		await vi.advanceTimersByTimeAsync(800);
		expect(mockSockets).toHaveLength(3);

		connection.disconnect();
	});

	it('resets retry progression after the replacement socket remains stable', async () => {
		vi.setSystemTime(0);
		const connection = new WsConnection();

		connection.connect('token');
		mockSockets[0].open();
		mockSockets[0].closeFromServer();
		await vi.advanceTimersByTimeAsync(250);

		mockSockets[1].open();
		expect(connection.connectionStatus.reconnectAttempt).toBe(1);
		await vi.advanceTimersByTimeAsync(10_000);
		expect(connection.connectionStatus.reconnectAttempt).toBe(0);

		mockSockets[1].closeFromServer();
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reconnectAttempt: 1,
			nextRetryAt: 10_500,
		});

		connection.disconnect();
	});

	it('does not overwrite destroyed status when disconnect rejects an in-flight heartbeat', async () => {
		const connection = new WsConnection();

		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		await vi.advanceTimersByTimeAsync(15_000);
		expect(lastSentPayload(socket)).toMatchObject({ type: 'ws-ping' });

		connection.disconnect();
		await flushPromises();

		expect(connection.connectionStatus).toMatchObject({
			phase: 'destroyed',
			reason: 'manual-disconnect',
		});
		expect(mockSockets).toHaveLength(1);
	});

	it('rejects pending requests when the socket closes', async () => {
		const connection = new WsConnection();

		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		const request = connection.sendRequest({ type: 'reconnect-state-query', queueChatIds: [] });
		socket.closeFromServer();

		await expect(request).rejects.toThrow('WebSocket disconnected');

		connection.disconnect();
	});

	it('keeps a progress request alive while correlated progress arrives', async () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		const onProgress = vi.fn();

		const request = connection.sendProgressRequest(
			{ type: 'chat-reload', chatId: 'chat-1' },
			{ type: 'chat-reload-progress', idleTimeoutMs: 30_000, onProgress },
		);
		expect(lastSentPayload(socket)).toMatchObject({
			type: 'chat-reload',
			clientRequestId: request.clientRequestId,
		});
		let settled = false;
		void request.response.then(() => {
			settled = true;
		});
		for (let second = 0; second < 90; second += 10) {
			await vi.advanceTimersByTimeAsync(10_000);
			socket.message({
				type: 'chat-reload-progress',
				clientRequestId: request.clientRequestId,
				chatId: 'chat-1',
				phase: 'reading',
				rows: second,
			});
		}
		expect(settled).toBe(false);
		expect(onProgress).toHaveBeenCalledTimes(9);
		expect(onProgress.mock.lastCall?.[1]).toEqual({
			connectionStartedAt: expect.any(Number), requestStartedAt: expect.any(Number),
		});

		socket.message(reloadReply(request.clientRequestId));
		await expect(request.response).resolves.toMatchObject({ message: { type: 'chat-reloaded' } });
		connection.disconnect();
	});

	it('drops malformed progress without settling or extending the idle timeout', async () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		const onProgress = vi.fn();
		const diagnostic = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		const request = connection.sendProgressRequest(
			{ type: 'chat-reload', chatId: 'chat-1' },
			{ type: 'chat-reload-progress', idleTimeoutMs: 5_000, onProgress },
		);
		const outcome = request.response.catch((error: unknown) => error);
		try {
			await vi.advanceTimersByTimeAsync(4_999);
			socket.message({ type: 'chat-reload-progress', clientRequestId: request.clientRequestId });
			expect(onProgress).not.toHaveBeenCalled();
			expect(diagnostic).toHaveBeenCalledOnce();
			let expired = false;
			void outcome.then(() => {
				expired = true;
			});
			await flushPromises();
			expect(expired).toBe(false);
			await vi.advanceTimersByTimeAsync(1);

			expect(await outcome).toMatchObject({ message: 'WS request timed out: chat-reload' });
		} finally {
			connection.disconnect();
		}
	});

	it('rejects correlated request errors with their structured code', async () => {
		const connection = new WsConnection();
		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();

		const request = connection.sendRequest({ type: 'chat-reload', chatId: 'chat-1' });
		const { clientRequestId } = lastSentPayload(socket);
		socket.message({
			type: 'client-request-error',
			clientRequestId,
			requestType: 'chat-reload',
			code: 'REQUEST_CANCELLED',
			message: 'Reload cancelled',
			retryable: true,
		});

		await expect(request).rejects.toMatchObject({
			name: 'WsRequestError',
			code: 'REQUEST_CANCELLED',
			retryable: true,
			message: 'REQUEST_CANCELLED: Reload cancelled',
		});
		connection.disconnect();
	});

	it.each(['chat-subscribe', 'chat-reload'] as const)(
		'settles missing-chat errors for %s without waiting for timeout',
		async (type) => {
			const connection = new WsConnection();
			connection.connect('token');
			const socket = mockSockets[0];
			socket.open();
			try {
				const request = connection.sendRequest({ type });
				const { clientRequestId } = lastSentPayload(socket);
				socket.message({
					type: 'client-request-error',
					clientRequestId,
					requestType: type,
					code: 'MISSING_CHAT_ID',
					message: `Missing chatId for "${type}"`,
					retryable: false,
				});
				await expect(request).rejects.toMatchObject({
					name: 'WsRequestError',
					code: 'MISSING_CHAT_ID',
					retryable: false,
				});
			} finally {
				connection.disconnect();
			}
		},
	);

	it('abandons offline sockets and reconnects immediately when the browser returns online', () => {
		const connection = new WsConnection();

		connection.connect('token');
		const first = mockSockets[0];
		first.open();

		window.dispatchEvent(new Event('offline'));

		expect(first.close).toHaveBeenCalledOnce();
		expect(connection.isConnected).toBe(false);
		expect(connection.connectionStatus).toMatchObject({
			phase: 'offline',
			reason: 'browser-offline',
		});
		expect(mockSockets).toHaveLength(1);

		window.dispatchEvent(new Event('online'));

		expect(mockSockets).toHaveLength(2);
		expect(mockSockets[1].url).not.toContain('stored-token');
		expect(mockSockets[1].protocols).toEqual([
			GARCON_WS_PROTOCOL,
			`${GARCON_WS_AUTH_PROTOCOL_PREFIX}stored-token`,
		]);
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'browser-online',
		});

		connection.disconnect();
	});

	it('waits for visibility before reconnecting a socket that closes in the background', async () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		const connection = new WsConnection();

		connection.connect('token');
		const socket = mockSockets[0];
		socket.open();
		visibilityState = 'hidden';
		document.dispatchEvent(new Event('visibilitychange'));
		socket.closeFromServer();

		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'socket-close',
			nextRetryAt: null,
		});
		await vi.advanceTimersByTimeAsync(30_000);
		expect(mockSockets).toHaveLength(1);

		visibilityState = 'visible';
		document.dispatchEvent(new Event('visibilitychange'));
		expect(mockSockets).toHaveLength(2);

		connection.disconnect();
	});

	it('defers an online reconnect while hidden and coalesces resume events', () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		const connection = new WsConnection();
		connection.connect('token');
		mockSockets[0].open();

		visibilityState = 'hidden';
		document.dispatchEvent(new Event('visibilitychange'));
		window.dispatchEvent(new Event('offline'));
		window.dispatchEvent(new Event('online'));
		expect(mockSockets).toHaveLength(1);

		visibilityState = 'visible';
		window.dispatchEvent(new Event('online'));
		document.dispatchEvent(new Event('visibilitychange'));
		expect(mockSockets).toHaveLength(2);
		connection.disconnect();
	});

	it('replaces a connecting socket after the resume dedupe window', async () => {
		vi.setSystemTime(0);
		const connection = new WsConnection();
		connection.connect('token');
		const stale = mockSockets[0];

		await vi.advanceTimersByTimeAsync(2_001);
		document.dispatchEvent(new Event('visibilitychange'));

		expect(stale.close).toHaveBeenCalledOnce();
		expect(mockSockets).toHaveLength(2);
		connection.disconnect();
	});

	it('replaces a pre-online attempt immediately and fences its late callbacks', async () => {
		const connection = new WsConnection();
		try {
			document.dispatchEvent(new Event('visibilitychange'));
			const stalled = mockSockets[0];
			const lateOpen = stalled.onopen;
			const lateClose = stalled.onclose;
			await vi.advanceTimersByTimeAsync(500);
			window.dispatchEvent(new Event('online'));
			expect(stalled.close).toHaveBeenCalledOnce();
			expect(mockSockets).toHaveLength(2);
			mockSockets[1].open();
			lateOpen?.(new Event('open'));
			lateClose?.(new CloseEvent('close'));
			expect(connection.isConnected).toBe(true);
			expect(connection.connectionStatus.phase).toBe('connected');
		} finally {
			connection.disconnect();
		}
	});

	it('coalesces overlapping signals after starting an online replacement', () => {
		const connection = new WsConnection();
		try {
			connection.connect('token');
			window.dispatchEvent(new Event('online'));
			const count = mockSockets.length;
			document.dispatchEvent(new Event('visibilitychange'));
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			window.dispatchEvent(new Event('online'));
			expect(mockSockets).toHaveLength(count);
		} finally {
			connection.disconnect();
		}
	});

	it('bounds a stalled foreground attempt to three seconds without an online event', async () => {
		const connection = new WsConnection();
		try {
			document.dispatchEvent(new Event('visibilitychange'));
			const stalled = mockSockets[0];
			await vi.advanceTimersByTimeAsync(2_999);
			expect(stalled.close).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			expect(stalled.close).toHaveBeenCalledOnce();
			await vi.advanceTimersByTimeAsync(250);
			expect(mockSockets).toHaveLength(2);
		} finally {
			connection.disconnect();
		}
	});

	it.each(['online', 'visibilitychange'])(
		'remembers %s during auth repair without bypassing the auth gate',
		async (signal) => {
			const connection = new WsConnection();
			connection.onAuthFailure = vi.fn();
			connection.connect('token');
			try {
				for (let attempt = 0; attempt < 3; attempt++) {
					mockSockets.at(-1)!.onclose?.(new CloseEvent('close', { code: 1006 }));
					connection.retryAfterAuthProbe();
					await vi.advanceTimersByTimeAsync(connection.connectionStatus.nextRetryAt! - Date.now());
				}
				mockSockets.at(-1)!.onclose?.(new CloseEvent('close', { code: 1006 }));
				const count = mockSockets.length;
				if (signal === 'online') window.dispatchEvent(new Event('online'));
				else document.dispatchEvent(new Event('visibilitychange'));
				await vi.advanceTimersByTimeAsync(500);
				expect(mockSockets).toHaveLength(count);
				connection.retryAfterAuthProbe();
				expect(mockSockets).toHaveLength(count + 1);
				expect(connection.connectionStatus).toMatchObject({
					reason: signal === 'online' ? 'browser-online' : 'visibility-visible',
					reconnectAttempt: 0,
				});
				const resumed = mockSockets.at(-1)!;
				await vi.advanceTimersByTimeAsync(3_000);
				expect(resumed.close).toHaveBeenCalledOnce();
			} finally {
				connection.disconnect();
			}
		},
	);

	it('preserves a pending resume through accepted credential replacement', async () => {
		const connection = new WsConnection();
		connection.connect('old-token');
		try {
			connection.pause('missing-auth');
			window.dispatchEvent(new Event('online'));
			connection.resumeForAuth('new-token');
			expect(connection.connectionStatus.reason).toBe('browser-online');
			const resumed = mockSockets.at(-1)!;
			await vi.advanceTimersByTimeAsync(3_000);
			expect(resumed.close).toHaveBeenCalledOnce();
		} finally {
			connection.disconnect();
		}
	});

	it('keeps an inactive workspace disconnected across browser and late auth signals', async () => {
		const connection = new WsConnection();
		try {
			connection.connect('token');
			mockSockets[0].open();
			connection.pause('workspace-inactive');
			window.dispatchEvent(new Event('offline'));
			window.dispatchEvent(new Event('online'));
			document.dispatchEvent(new Event('visibilitychange'));
			connection.retryAfterAuthProbe();
			connection.resumeForAuth('token');
			await vi.advanceTimersByTimeAsync(30_000);
			expect(mockSockets).toHaveLength(1);
			expect(connection.connectionStatus).toMatchObject({
				phase: 'idle',
				reason: 'workspace-inactive',
			});
			connection.connect('token');
			expect(mockSockets).toHaveLength(2);
		} finally {
			connection.disconnect();
		}
	});

	it.each(['retryAfterAuthProbe', 'resumeForAuth', 'connect'] as const)(
		'defers pending resume work while hidden through %s',
		(method) => {
			let visibilityState: DocumentVisibilityState = 'visible';
			vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
			const connection = new WsConnection();
			connection.connect('token');
			try {
				connection.pause('missing-auth');
				window.dispatchEvent(new Event('online'));
				visibilityState = 'hidden';
				document.dispatchEvent(new Event('visibilitychange'));
				if (method === 'retryAfterAuthProbe') connection.retryAfterAuthProbe();
				else connection[method]('new-token');
				expect(mockSockets).toHaveLength(1);
				visibilityState = 'visible';
				document.dispatchEvent(new Event('visibilitychange'));
				expect(mockSockets).toHaveLength(2);
			} finally {
				connection.disconnect();
			}
		},
	);

	it.each([4_000, 9_000])(
		'allows a %s ms handshake after two fast recovery attempts',
		async (handshakeMs) => {
			let visibilityState: DocumentVisibilityState = 'visible';
			vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
			const connection = new WsConnection();
			connection.connect('token');
			mockSockets[0].open();
			vi.stubGlobal(
				'WebSocket',
				class extends MockWebSocket {
					constructor(url: string, protocols?: string | string[]) {
						super(url, protocols);
						setTimeout(() => {
							if (this.readyState === MockWebSocket.CONNECTING) this.open();
						}, handshakeMs);
					}
				},
			);
			try {
				visibilityState = 'hidden';
				document.dispatchEvent(new Event('visibilitychange'));
				mockSockets[0].closeFromServer();
				visibilityState = 'visible';
				document.dispatchEvent(new Event('visibilitychange'));
				await vi.advanceTimersByTimeAsync(3_000 + 250 + 3_000 + 800);
				expect(mockSockets).toHaveLength(4);
				expect(mockSockets[1].close).toHaveBeenCalledOnce();
				expect(mockSockets[2].close).toHaveBeenCalledOnce();
				await vi.advanceTimersByTimeAsync(500);
				document.dispatchEvent(new Event('visibilitychange'));
				window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
				await vi.advanceTimersByTimeAsync(handshakeMs - 500);
				expect(connection.isConnected).toBe(true);
				expect(mockSockets).toHaveLength(4);
			} finally {
				connection.disconnect();
			}
		},
	);

	it('keeps two fast watchdogs across stalled retries and restores ordinary retries after stability', async () => {
		const connection = new WsConnection();
		try {
			document.dispatchEvent(new Event('visibilitychange'));
			await vi.advanceTimersByTimeAsync(3_000);
			expect(mockSockets[0].close).toHaveBeenCalledOnce();
			await vi.advanceTimersByTimeAsync(250);
			const retry = mockSockets[1];
			await vi.advanceTimersByTimeAsync(2_999);
			expect(retry.close).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			expect(retry.close).toHaveBeenCalledOnce();
			await vi.advanceTimersByTimeAsync(800);
			mockSockets[2].open();
			await vi.advanceTimersByTimeAsync(10_000);
			mockSockets[2].closeFromServer();
			await vi.advanceTimersByTimeAsync(250);
			const ordinaryRetry = mockSockets[3];
			await vi.advanceTimersByTimeAsync(9_999);
			expect(ordinaryRetry.close).not.toHaveBeenCalled();
			await vi.advanceTimersByTimeAsync(1);
			expect(ordinaryRetry.close).toHaveBeenCalledOnce();
		} finally {
			connection.disconnect();
		}
	});

	it.each(['visibilitychange', 'pageshow'])(
		'restarts backoff on %s while retaining exponential retries within that foreground',
		async (signal) => {
			let visibilityState: DocumentVisibilityState = 'visible';
			vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
			const connection = new WsConnection();
			connection.onAuthFailure = () => connection.retryAfterAuthProbe();
			connection.connect('token');
			try {
				for (let cycle = 0; cycle < 4; cycle++) {
					visibilityState = 'hidden';
					document.dispatchEvent(new Event('visibilitychange'));
					mockSockets.at(-1)!.closeFromServer();
					visibilityState = 'visible';
					if (signal === 'pageshow')
						window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
					else document.dispatchEvent(new Event('visibilitychange'));
					mockSockets.at(-1)!.onclose?.(new CloseEvent('close', { code: 1006 }));
					expect(connection.connectionStatus.nextRetryAt! - Date.now()).toBe(250);
					await vi.advanceTimersByTimeAsync(250);
					mockSockets.at(-1)!.open();
				}
				mockSockets.at(-1)!.closeFromServer();
				expect(connection.connectionStatus.nextRetryAt! - Date.now()).toBe(800);
			} finally {
				connection.disconnect();
			}
		},
	);

	it('shortens an existing attempt on resume without extending it on overlapping signals', async () => {
		const connection = new WsConnection();
		try {
			connection.connect('token');
			const stalled = mockSockets[0];
			await vi.advanceTimersByTimeAsync(500);
			document.dispatchEvent(new Event('visibilitychange'));
			await vi.advanceTimersByTimeAsync(500);
			window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
			await vi.advanceTimersByTimeAsync(2_000);
			expect(stalled.close).toHaveBeenCalledOnce();
		} finally {
			connection.disconnect();
		}
	});

	it('retries when a connection attempt never settles', async () => {
		vi.setSystemTime(0);
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		const connection = new WsConnection();
		connection.connect('token');
		mockSockets[0].open();
		mockSockets[0].closeFromServer();
		await vi.advanceTimersByTimeAsync(250);
		const stalled = mockSockets[1];

		await vi.advanceTimersByTimeAsync(10_000);

		expect(stalled.close).toHaveBeenCalledOnce();
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'connect-timeout',
			episodeId: 1,
			reconnectAttempt: 2,
			nextRetryAt: 11_050,
			lastDisconnectedAt: 0,
		});
		expect(mockSockets).toHaveLength(2);

		await vi.advanceTimersByTimeAsync(800);
		expect(mockSockets).toHaveLength(3);
		expect(warning).toHaveBeenCalledWith('WebSocket connection attempt timed out');
		connection.disconnect();
	});

	it('defers a timed-out connection attempt while hidden until the page is visible', async () => {
		let visibilityState: DocumentVisibilityState = 'visible';
		vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibilityState);
		vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		const connection = new WsConnection();
		connection.connect('token');
		const stalled = mockSockets[0];

		visibilityState = 'hidden';
		document.dispatchEvent(new Event('visibilitychange'));
		await vi.advanceTimersByTimeAsync(10_000);

		expect(stalled.close).toHaveBeenCalledOnce();
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'connect-timeout',
			nextRetryAt: null,
		});
		await vi.advanceTimersByTimeAsync(30_000);
		expect(mockSockets).toHaveLength(1);

		visibilityState = 'visible';
		document.dispatchEvent(new Event('visibilitychange'));
		expect(mockSockets).toHaveLength(2);
		connection.disconnect();
	});

	it('clears the connect watchdog on disconnect', async () => {
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		const connection = new WsConnection();
		connection.connect('token');
		await vi.advanceTimersByTimeAsync(5_000);

		connection.disconnect();
		await vi.advanceTimersByTimeAsync(10_000);

		expect(mockSockets).toHaveLength(1);
		expect(mockSockets[0].close).toHaveBeenCalledOnce();
		expect(connection.connectionStatus.phase).toBe('destroyed');
		expect(warning).not.toHaveBeenCalledWith('WebSocket connection attempt timed out');
	});

	it('clears the connect watchdog when a replacement attempt starts', async () => {
		vi.setSystemTime(0);
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		const connection = new WsConnection();
		connection.connect('token');
		await vi.advanceTimersByTimeAsync(5_000);

		connection.connect('token');
		const replacement = mockSockets[1];
		expect(mockSockets[0].close).toHaveBeenCalledOnce();

		await vi.advanceTimersByTimeAsync(5_000);
		expect(replacement.close).not.toHaveBeenCalled();
		expect(connection.connectionStatus.phase).toBe('connecting');

		await vi.advanceTimersByTimeAsync(5_000);
		expect(replacement.close).toHaveBeenCalledOnce();
		expect(warning).toHaveBeenCalledWith('WebSocket connection attempt timed out');
		expect(connection.connectionStatus).toMatchObject({
			phase: 'reconnecting',
			reason: 'connect-timeout',
			episodeId: 0,
			reconnectAttempt: 1,
			nextRetryAt: 15_250,
			lastDisconnectedAt: 15_000,
		});
		connection.disconnect();
	});

	it('preserves the failed phase when a timed-out attempt outlives missing auth', async () => {
		vi.setSystemTime(0);
		vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		const connection = new WsConnection();
		connection.connect('token');
		await vi.advanceTimersByTimeAsync(5_000);

		connection.connect(null);
		expect(connection.connectionStatus).toMatchObject({
			phase: 'failed',
			reason: 'missing-auth',
		});

		await vi.advanceTimersByTimeAsync(5_000);
		expect(mockSockets[0].close).toHaveBeenCalledOnce();
		expect(connection.connectionStatus).toMatchObject({
			phase: 'failed',
			reason: 'connect-timeout',
			episodeId: 0,
			reconnectAttempt: 1,
			nextRetryAt: 10_250,
			lastDisconnectedAt: 5_000,
		});
		expect(mockSockets).toHaveLength(1);
		connection.disconnect();
	});
});
