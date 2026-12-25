import { describe, expect, it, onTestFinished, vi } from 'vitest';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import type { ChatProcessingEntry, ChatProcessingPhase } from '$shared/chat-types';
import type { ChatSessionsPort } from '$lib/chat/sessions/chat-sessions-contract';
import { ChatProcessingReconciler } from '$lib/chat/sync/chat-processing-reconciler.svelte';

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

describe('processing updates over the socket', () => {
	it('reduces phase events and correlated snapshots in same-socket receipt order', async () => {
		const socket = openPushFixture();
		onTestFinished(() => socket.close());
		const connection = socket.ws;
		const processing = processingHarness();
		const reconciler = new ChatProcessingReconciler(connection, processing.sessions);
		const info = vi.spyOn(console, 'info').mockImplementation(() => undefined);
		socket.open();

		socket.send({
			type: 'chat-processing-updated',
			chatId: 'chat-1',
			phase: 'running',
		});
		const listener = vi.fn();
		connection.onMessageType('ws-pong', listener);
		const probe = connection.requestProcessingSnapshot();
		const ping = socket.sent.at(-1)!;
		socket.send({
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
		socket.send({
			type: 'chat-processing-updated',
			chatId: 'chat-1',
			phase: 'running',
		});

		expect(processing.order).toEqual(['event:running', 'snapshot:null', 'event:running']);
		expect(processing.phase('chat-1')).toBe('running');
		info.mockRestore();
		reconciler.destroy();
	});

	it('rejects a malformed processing probe response without mutating processing state', async () => {
		const socket = openPushFixture();
		onTestFinished(() => socket.close());
		const connection = socket.ws;
		const processing = processingHarness();
		const reconciler = new ChatProcessingReconciler(connection, processing.sessions);
		const protocolError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		socket.open();

		const probe = connection.requestProcessingSnapshot();
		const ping = socket.sent.at(-1)!;
		socket.send({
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
	});

	it('rejects a pong without an instance identity before applying processing', async () => {
		const socket = openPushFixture();
		onTestFinished(() => socket.close());
		const connection = socket.ws;
		const processing = processingHarness();
		const reconciler = new ChatProcessingReconciler(connection, processing.sessions);
		const protocolError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
		socket.open();

		const probe = connection.requestProcessingSnapshot();
		const ping = socket.sent.at(-1)!;
		socket.send({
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
	});
});
