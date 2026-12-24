import { WsConnection } from '../connection.svelte.js';

export function openPushFixture() {
	const original = globalThis.WebSocket;
	const sent: Record<string, unknown>[] = [];
	let deliver: ((data: unknown) => void) | undefined;
	let openSocket: (() => void) | undefined;
	class TestSocket extends EventTarget {
		static readonly CLOSED = 3;
		static readonly OPEN = 1;
		readonly readyState = TestSocket.OPEN;
		onopen: (() => void) | null = null;
		onmessage: ((event: MessageEvent) => void) | null = null;

		constructor() {
			super();
			openSocket = () => this.onopen?.();
			deliver = (data) =>
				this.onmessage?.(
					new MessageEvent('message', {
						data: JSON.stringify(data),
					}),
				);
		}

		close() {}
		send(data: unknown) {
			sent.push(JSON.parse(String(data)) as Record<string, unknown>);
		}
	}
	Object.defineProperty(globalThis, 'WebSocket', {
		configurable: true,
		writable: true,
		value: TestSocket,
	});
	const ws = new WsConnection();
	ws.connect(null, true);
	return {
		ws,
		sent,
		open() {
			openSocket?.();
		},
		send(data: unknown) {
			if (!deliver) throw new Error('WebSocket was not created');
			deliver(data);
		},
		close() {
			ws.disconnect();
			Object.defineProperty(globalThis, 'WebSocket', {
				configurable: true,
				writable: true,
				value: original,
			});
		},
	};
}
