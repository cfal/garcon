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
		jpeg: new Uint8Array([1]),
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
		const socket = connection.attachBrowserPreview();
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
		const socket = connection.attachBrowserPreview();
		const staleClose = socket.onclose;
		socket.receive(frame(3, watchId));
		expect(socket.sent).toEqual([]);
		socket.close();
		vi.advanceTimersByTime(249);
		expect(connection.sent).toHaveLength(2);
		vi.advanceTimersByTime(251);
		const replacement = connection.attachBrowserPreview();
		staleClose?.({ code: 4001 });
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
			{ type: 'browser-preview-ticket-request', requestId: expect.any(String) },
		]);
		transport.destroy();
	});

	it('discards tickets across primary replacement and cancels retries after the final unwatch', () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const { connection, transport } = setup();
		connection.setConnected(true);
		transport.watch(target);
		const first = connection.sent.find(
			(message) => message.type === 'browser-preview-ticket-request',
		)!;
		connection.setConnected(false);
		connection.setConnected(true);
		connection.receive({
			type: 'browser-preview-ticket',
			requestId: first.requestId,
			ticket: 'old',
		});
		expect(connection.children).toHaveLength(0);
		const child = connection.attachBrowserPreview();
		child.onmessage?.({ data: new ArrayBuffer(2) });
		expect(child.readyState).toBe(3);
		transport.unwatch(target.executorId, target.tabId);
		vi.advanceTimersByTime(30000);
		expect(
			connection.sent.filter((message) => message.type === 'browser-preview-ticket-request'),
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
			connection.sent.filter((message) => message.type === 'browser-preview-ticket-request');
		const retire = (requestId: string) =>
			connection.receive({ type: 'browser-preview-retired', requestId });
		const first = requests()[0]!.requestId;
		connection.receive({ type: 'browser-preview-ticket', requestId: first, ticket: 'early' });
		const lateOpen = connection.children[0]!.onopen!;
		retire(first);
		lateOpen();
		retire(first);
		vi.advanceTimersByTime(249);
		expect(requests()).toHaveLength(1);
		vi.advanceTimersByTime(251);
		expect(requests()).toHaveLength(2);
		const second = requests()[1]!.requestId;
		const child = connection.attachBrowserPreview();
		const { watchId } = connection.sent.find((message) => message.type === 'browser-watch')!;
		child.receive(frame(1, watchId));
		retire(first);
		connection.receive({ type: 'browser-preview-ticket', requestId: second, ticket: 'duplicate' });
		vi.advanceTimersByTime(60_000);
		expect(connection.children).toHaveLength(2);
		expect(child.readyState).toBe(1);
		const lateClose = child.onclose!;
		retire(second);
		expect(child.readyState).toBe(3);
		lateClose({ code: 4002 });
		vi.advanceTimersByTime(500);
		expect(requests()).toHaveLength(3);
		connection.attachBrowserPreview().close();
		retire(requests()[2]!.requestId);
		vi.advanceTimersByTime(1000);
		expect(requests()).toHaveLength(4);
		connection.attachBrowserPreview();
		transport.unwatch(target.executorId, target.tabId);
		retire(requests()[3]!.requestId);
		vi.advanceTimersByTime(30_000);
		expect(requests()).toHaveLength(4);
		transport.destroy();
	});

	it.each([
		[9_999, 500],
		[10_000, 250],
	])('retiring a matched preview at %i ms gives a minimum retry of %i ms', (age, delay) => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const random = vi.spyOn(Math, 'random').mockReturnValue(0);
		const { connection, transport } = setup();
		try {
			connection.setConnected(true);
			transport.watch(target);
			const { watchId } = connection.sent.find((message) => message.type === 'browser-watch')!;
			connection.attachBrowserPreview().close();
			vi.advanceTimersByTime(250);
			const requests = () =>
				connection.sent.filter((message) => message.type === 'browser-preview-ticket-request');
			const child = connection.attachBrowserPreview();
			child.receive(frame(1, watchId));
			expect(vi.getTimerCount()).toBe(0);
			vi.advanceTimersByTime(age);
			connection.receive({ type: 'browser-preview-retired', requestId: requests()[1]!.requestId });
			vi.advanceTimersByTime(delay - 1);
			expect(requests()).toHaveLength(2);
			vi.advanceTimersByTime(1);
			expect(requests()).toHaveLength(3);
		} finally {
			random.mockRestore();
			transport.destroy();
		}
	});

	it.each([0, 20_000])(
		'requires a stable socket and frame progress at %i ms to recover',
		(firstFrameAt) => {
			vi.useFakeTimers();
			vi.stubGlobal('WebSocket', { OPEN: 1 });
			const { connection, transport, frames } = setup();
			connection.setConnected(true);
			transport.watch(target);
			const { watchId } = connection.sent.find((message) => message.type === 'browser-watch')!;
			const requests = () =>
				connection.sent.filter((message) => message.type === 'browser-preview-ticket-request');
			for (let attempt = 0; attempt < 4; attempt++) {
				const requestId = requests().at(-1)!.requestId;
				connection.attachBrowserPreview();
				vi.advanceTimersByTime(15_000);
				connection.receive({ type: 'browser-preview-retired', requestId });
				expect(transport.previewStatus).toBe(attempt === 3 ? 'unavailable' : 'reconnecting');
				const minimum = 250 * 2 ** attempt;
				vi.advanceTimersByTime(minimum - 1);
				expect(requests()).toHaveLength(attempt + 1);
				vi.advanceTimersByTime(minimum + 1);
				expect(requests()).toHaveLength(attempt + 2);
			}
			const recovered = connection.attachBrowserPreview();
			vi.advanceTimersByTime(firstFrameAt);
			expect(transport.previewStatus).toBe('unavailable');
			recovered.receive(frame(1, 'stale'));
			expect(transport.previewStatus).toBe('unavailable');
			recovered.receive(frame(1, watchId));
			expect(transport.previewStatus).toBe('live');
			frames[0].consume();
			transport.unwatch(target.executorId, target.tabId);
			vi.advanceTimersByTime(500);
			transport.watch(target);
			expect(transport.previewStatus).toBe('live');
			vi.advanceTimersByTime(60_000);
			expect(transport.previewStatus).toBe('live');
			expect(requests()).toHaveLength(5);
			recovered.close();
			expect(transport.previewStatus).toBe('reconnecting');
			vi.advanceTimersByTime(500);
			expect(requests()).toHaveLength(6);
			transport.destroy();
		},
	);

	it.each([4001, 4002])(
		'blocks preview retries for the same authenticated parent on %i',
		(code) => {
			vi.useFakeTimers();
			vi.stubGlobal('WebSocket', { OPEN: 1 });
			const { connection, transport } = setup();
			connection.setConnected(true);
			transport.watch(target);
			expect(transport.previewStatus).toBe('connecting');
			const socket = connection.attachBrowserPreview();
			expect(socket.binaryType).toBe('arraybuffer');
			expect(transport.previewStatus).toBe('live');
			const parent = connection.browserPreviewParent;
			const lateClose = socket.onclose!;
			socket.close(code);
			expect(connection.probes).toEqual([parent]);
			transport.unwatch(target.executorId, target.tabId);
			transport.watch(target);
			vi.advanceTimersByTime(60000);
			expect(
				connection.sent.filter((m) => m.type === 'browser-preview-ticket-request'),
			).toHaveLength(1);
			expect(transport.connected).toBe(true);
			connection.setConnected(false);
			connection.setConnected(true);
			const replacement = connection.attachBrowserPreview();
			lateClose({ code });
			expect(transport.previewStatus).toBe('live');
			transport.unwatch(target.executorId, target.tabId);
			replacement.close(code);
			expect(connection.probes).toEqual([parent]);
			transport.destroy();
		},
	);

	it('honors refusal delays and routes pairing before general browser handling in either order', () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const { connection, transport } = setup();
		const consumers = [...connection.consumers].reverse();
		connection.consumers.clear();
		for (const consumer of consumers) connection.consumers.add(consumer);
		connection.setConnected(true);
		transport.watch(target);
		const requests = () =>
			connection.sent.filter((m) => m.type === 'browser-preview-ticket-request');
		const refuse = () =>
			connection.receive({
				type: 'browser-preview-ticket-refused',
				requestId: requests().at(-1)!.requestId,
				retryAfterMs: 1000,
			});
		refuse();
		expect(transport.previewStatus).toBe('reconnecting');
		vi.advanceTimersByTime(999);
		expect(requests()).toHaveLength(1);
		vi.advanceTimersByTime(1);
		expect(requests()).toHaveLength(2);
		const child = connection.attachBrowserPreview();
		refuse();
		expect(child.readyState).toBe(1);
		transport.destroy();
	});

	it('reuses open previews for one second and closes immediately when hidden during grace', () => {
		vi.useFakeTimers();
		vi.stubGlobal('WebSocket', { OPEN: 1 });
		const doc = Object.assign(new EventTarget(), { hidden: false });
		vi.stubGlobal('document', doc);
		const { connection, transport } = setup();
		connection.setConnected(true);
		transport.watch(target);
		const child = connection.attachBrowserPreview();
		transport.unwatch(target.executorId, target.tabId);
		vi.advanceTimersByTime(999);
		transport.watch(target);
		vi.advanceTimersByTime(1000);
		expect(child.readyState).toBe(1);
		expect(transport.previewStatus).toBe('live');
		transport.unwatch(target.executorId, target.tabId);
		vi.advanceTimersByTime(1000);
		expect(child.readyState).toBe(3);
		transport.watch(target);
		const next = connection.attachBrowserPreview();
		transport.unwatch(target.executorId, target.tabId);
		doc.hidden = true;
		doc.dispatchEvent(new Event('visibilitychange'));
		expect(next.readyState).toBe(3);
		expect(transport.previewStatus).toBe('idle');
		transport.destroy();
	});

	it('keeps jitter at the retry ceiling without exceeding thirty seconds', () => {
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
				[0, 4000],
				[0, 8000],
				[0, 15000],
				[0.5, 22500],
				[0.9996, 29994],
			]) {
				random.mockReturnValue(sample);
				const count = connection.sent.length;
				connection.attachBrowserPreview().close();
				if (delay >= 2000) expect(transport.previewStatus).toBe('unavailable');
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
