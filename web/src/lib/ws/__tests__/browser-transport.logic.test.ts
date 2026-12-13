import { describe, expect, it } from 'vitest';
import type { BrowserFrameMessage } from '$shared/browser';
import { BrowserTransport, type BrowserTabEventMessage } from '../browser-transport.svelte.js';
import { FakePrimaryConnection } from './fake-primary-connection.js';

const target = { executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' };

function frame(seq: number, tabId = 'tab-1'): BrowserFrameMessage {
	return {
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
	const frames: BrowserFrameMessage[] = [];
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
		connection.receive(frame(1, 'other-tab'));
		connection.receive(frame(2));
		expect(frames.map((message) => message.seq)).toEqual([2]);
	});

	it('acknowledges frames only for watched tabs', () => {
		const { connection, transport } = setup();
		connection.setConnected(true);
		expect(transport.ackFrame('local', 'tab-1', 3)).toBe(false);
		transport.watch(target);
		expect(transport.ackFrame('local', 'tab-1', 3)).toBe(true);
		expect(connection.sent.at(-1)).toEqual({
			type: 'browser-frame-ack',
			executorId: 'local',
			tabId: 'tab-1',
			seq: 3,
		});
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
			{ type: 'browser-watch', executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-1' },
		]);
		connection.setConnected(false);
		connection.sent.length = 0;
		transport.unwatch('local', 'tab-1');
		connection.setConnected(true);
		expect(connection.sent).toEqual([
			{ type: 'browser-watch', executorId: 'remote', runtimeId: 'runtime-2', tabId: 'tab-2' },
		]);
	});

	it('forgets watches of a retired runtime and stops claiming after destroy', () => {
		const { connection, transport } = setup();
		connection.setConnected(true);
		transport.watch(target);
		transport.forgetWatches((watch) => watch.runtimeId === 'runtime-1');
		expect(transport.ackFrame('local', 'tab-1', 1)).toBe(false);
		expect(connection.sent.at(-1)).toEqual({
			type: 'browser-unwatch',
			executorId: 'local',
			tabId: 'tab-1',
		});
		transport.destroy();
		expect(connection.receive({ type: 'browser-runtime-changed', executorId: 'local' })).toBe(
			false,
		);
		expect(transport.resize(target, { width: 800, height: 600, deviceScaleFactor: 1 })).toBe(false);
	});
});
