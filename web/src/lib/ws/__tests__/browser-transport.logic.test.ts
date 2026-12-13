import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ViewerFrame } from '../browser-transport.svelte.js';
import type { BrowserFrameMessage } from '$shared/browser';
import { BrowserTransport, type BrowserTabEventMessage } from '../browser-transport.svelte.js';
import { FakePrimaryConnection } from './fake-primary-connection.js';

const target = { executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' };

function frame(seq: number, watchId: string, tabId = 'tab-1'): BrowserFrameMessage {
	return {
		watchId,
		type: 'browser-frame',
		executorId: 'local',
		runtimeId: 'runtime-1',
		tabId,
		seq,
		dataBase64: 'AAAA',
		width: 800,
		height: 600,
		viewportWidth: 800,
		viewportHeight: 600,
	};
}

function setup() {
	const connection = new FakePrimaryConnection();
	const events: BrowserTabEventMessage[] = [];
	const frames: ViewerFrame[] = [];
	let reconnects = 0;
	const transport = new BrowserTransport({
		connection,
		onEvent: (message) => events.push(message),
		onFrame: (message) => frames.push(message),
		onReconnected: () => (reconnects += 1),
	});
	return { connection, events, frames, transport, reconnects: () => reconnects };
}

describe('BrowserTransport', () => {
	afterEach(() => {
		vi.useRealTimers();
		vi.unstubAllGlobals();
	});
	it('claims every browser frame, including malformed ones, and leaves other frames alone', () => {
		const { connection, events } = setup();
		expect(connection.receive({ type: 'browser-runtime-changed', executorId: 'local' })).toBe(true);
		expect(connection.receive({ type: 'browser-tab-closed', executorId: 'local' })).toBe(true);
		expect(connection.receive({ type: 'terminal-output', terminalId: 't' })).toBe(false);
		expect(events).toEqual([{ type: 'browser-runtime-changed', executorId: 'local' }]);
	});

	it('never sends while disconnected and forwards frames only for watched tabs', () => {
		const { connection, frames, transport } = setup();
		transport.watch(target);
		expect(connection.sent).toEqual([]);
		expect(transport.sendInput(target, { kind: 'text', text: 'a' })).toBe(false);
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		connection.setConnected(true);
		const { watchId } = connection.sent.find((message) => message.type === 'browser-watch')!;
		const socket = connection.attachBulk();
		connection.receive(frame(1, watchId));
		socket.receive(frame(1, watchId, 'other-tab'));
		socket.receive(frame(1, 'stale'));
		socket.receive(frame(2, watchId));
		expect(frames.map((message) => message.seq)).toEqual([2]);
		transport.destroy();
	});

	it('acknowledges frames only for watched tabs', () => {
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		vi.useFakeTimers();
		const { connection, transport, frames } = setup();
		connection.setConnected(true);
		expect(connection.sent).toEqual([]);
		transport.watch(target);
		const { watchId } = connection.sent.find((message) => message.type === 'browser-watch')!;
		const socket = connection.attachBulk();
		const staleClose = socket.onclose;
		socket.receive(frame(3, watchId));
		expect(socket.sent).toEqual([]);
		socket.close();
		vi.advanceTimersByTime(249);
		expect(connection.sent).toHaveLength(2);
		vi.advanceTimersByTime(251);
		const replacement = connection.attachBulk();
		staleClose?.();
		frames[0].consume();
		expect(replacement.sent).toEqual([]);
		replacement.receive(frame(3, watchId));
		frames[1].consume();
		frames[1].consume();
		expect(replacement.sent).toHaveLength(1);
		expect(replacement.sent.at(-1)).toEqual({
			type: 'browser-frame-ack',
			watchId,
			runtimeId: target.runtimeId,
			executorId: 'local',
			tabId: 'tab-1',
			seq: 3,
		});
		transport.destroy();
	});

	it('re-sends watches after a reconnect and after the executor browser subscribes again', () => {
		const { connection, transport, reconnects } = setup();
		transport.watch(target);
		transport.watch({ executorId: 'remote', runtimeId: 'runtime-2', tabId: 'tab-2' });
		connection.setConnected(true);
		expect(connection.sent.filter((message) => message.type === 'browser-watch')).toHaveLength(2);
		expect(reconnects()).toBe(1);
		connection.sent.length = 0;
		connection.receive({ type: 'browser-runtime-changed', executorId: 'local' });
		expect(connection.sent).toEqual([
			{
				type: 'browser-watch',
				watchId: expect.any(String),
				executorId: 'local',
				runtimeId: 'runtime-1',
				tabId: 'tab-1',
			},
		]);
		connection.setConnected(false);
		connection.sent.length = 0;
		transport.unwatch('local', 'tab-1');
		connection.setConnected(true);
		expect(connection.sent).toEqual([
			{
				type: 'browser-watch',
				watchId: expect.any(String),
				executorId: 'remote',
				runtimeId: 'runtime-2',
				tabId: 'tab-2',
			},
			{ type: 'bulk-ticket-request', requestId: expect.any(String) },
		]);
		transport.destroy();
	});

	it('discards tickets across primary replacement and cancels retries after the final unwatch', () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const { connection, transport } = setup();
		connection.setConnected(true);
		transport.watch(target);
		const first = connection.sent.find((message) => message.type === 'bulk-ticket-request')!;
		connection.setConnected(false);
		connection.setConnected(true);
		connection.receive({ type: 'bulk-ticket', requestId: first.requestId, ticket: 'old' });
		expect(connection.children).toHaveLength(0);
		const child = connection.attachBulk();
		child.receive({ type: 'browser-runtime-changed', executorId: 'local' });
		expect(child.readyState).toBe(3);
		transport.unwatch(target.executorId, target.tabId);
		vi.advanceTimersByTime(30000);
		expect(
			connection.sent.filter((message) => message.type === 'bulk-ticket-request'),
		).toHaveLength(2);
		expect(connection.isConnected).toBe(true);
		transport.destroy();
	});

	it('retries a retired pairing once even before open and ignores stale retirements', () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const { connection, transport } = setup();
		connection.setConnected(true);
		transport.watch(target);
		const requests = () =>
			connection.sent.filter((message) => message.type === 'bulk-ticket-request');
		const retire = (requestId: string) => connection.receive({ type: 'bulk-retired', requestId });
		const first = requests()[0]!.requestId;
		connection.receive({ type: 'bulk-ticket', requestId: first, ticket: 'early' });
		const lateOpen = connection.children[0]!.onopen!;
		retire(first);
		lateOpen();
		retire(first);
		vi.advanceTimersByTime(249);
		expect(requests()).toHaveLength(1);
		vi.advanceTimersByTime(251);
		expect(requests()).toHaveLength(2);
		const second = requests()[1]!.requestId;
		const child = connection.attachBulk();
		retire(first);
		connection.receive({ type: 'bulk-ticket', requestId: second, ticket: 'duplicate' });
		vi.advanceTimersByTime(60_000);
		expect(connection.children).toHaveLength(2);
		expect(child.readyState).toBe(1);
		const lateClose = child.onclose!;
		retire(second);
		expect(child.readyState).toBe(3);
		lateClose();
		vi.advanceTimersByTime(500);
		expect(requests()).toHaveLength(3);
		connection.attachBulk().close();
		retire(requests()[2]!.requestId);
		vi.advanceTimersByTime(1000);
		expect(requests()).toHaveLength(4);
		connection.attachBulk();
		transport.unwatch(target.executorId, target.tabId);
		retire(requests()[3]!.requestId);
		vi.advanceTimersByTime(30_000);
		expect(requests()).toHaveLength(4);
		transport.destroy();
	});

	it('keeps jitter at the retry ceiling without exceeding five seconds', () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const random = vi.spyOn(Math, 'random').mockReturnValue(0);
		const { connection, transport } = setup();
		try {
			connection.setConnected(true);
			transport.watch(target);
			for (const [sample, delay] of [
				[0, 250],
				[0, 500],
				[0, 1000],
				[0, 2000],
				[0, 2500],
				[0.5, 3750],
				[0.9996, 4999],
			]) {
				random.mockReturnValue(sample);
				const count = connection.sent.length;
				connection.attachBulk().close();
				vi.advanceTimersByTime(delay - 1);
				expect(connection.sent).toHaveLength(count);
				vi.advanceTimersByTime(1);
				expect(connection.sent).toHaveLength(count + 1);
			}
		} finally {
			random.mockRestore();
			transport.destroy();
		}
	});

	it('forgets watches of a retired runtime and stops claiming after destroy', () => {
		const { connection, transport } = setup();
		connection.setConnected(true);
		transport.watch(target);
		transport.forgetWatches((watch) => watch.runtimeId === 'runtime-1');
		expect(transport.isWatching('local', 'tab-1')).toBe(false);
		expect(connection.sent.at(-1)).toEqual({
			type: 'browser-unwatch',
			watchId: expect.any(String),
			executorId: 'local',
			tabId: 'tab-1',
		});
		transport.destroy();
		expect(connection.receive({ type: 'browser-runtime-changed', executorId: 'local' })).toBe(
			false,
		);
		expect(transport.resize(target, { width: 800, height: 600, deviceScaleFactor: 1 }, 'r')).toBe(
			false,
		);
	});
});
