import { parsePrimaryWsServerMessage } from '$shared/ws-protocol';
import type { BrowserFrameMessage } from '$shared/browser';
import type { PrimaryWsClientMessage } from '$shared/ws-protocol';
import type { PairedConnectionPort, BrowserPreviewParent, WsConnectionListener, WsMessageConsumer } from '../connection-types.js';

class FakeBrowserPreviewSocket {
	readyState = 1;
	protocol = 'garcon-v1';
	onopen: (() => void) | null = null;
	binaryType = 'blob';
	onclose: ((event: { code: number }) => void) | null = null;
	onmessage: ((event: { data: unknown }) => void) | null = null;
	readonly sent: unknown[] = [];
	send(value: string) {
		this.sent.push(JSON.parse(value));
	}
	close(code = 1000) {
		this.readyState = 3;
		this.onclose?.({ code });
	}
	receive({ jpeg, ...frame }: BrowserFrameMessage) {
		const header = new TextEncoder().encode(JSON.stringify(frame));
		const bytes = new Uint8Array(4 + header.length + jpeg.length);
		new DataView(bytes.buffer).setUint32(0, header.length);
		bytes.set(header, 4);
		bytes.set(jpeg, 4 + header.length);
		this.onmessage?.({ data: bytes.buffer });
	}
}

export class FakePrimaryConnection implements PairedConnectionPort {
	browserPreviewParent: BrowserPreviewParent | null = null;
	readonly probes: BrowserPreviewParent[] = [];
	readonly children: FakeBrowserPreviewSocket[] = [];
	attachBrowserPreview() {
		const request = this.sent
			.filter((message) => message.type === 'browser-preview-ticket-request')
			.at(-1)!;
		this.receive({ type: 'browser-preview-ticket', requestId: request.requestId, ticket: 'test' });
		const socket = this.children.at(-1)!;
		socket.onopen?.();
		return socket;
	}
	isConnected = false;
	readonly sent: PrimaryWsClientMessage[] = [];
	readonly consumers = new Set<WsMessageConsumer>();
	readonly listeners = new Set<WsConnectionListener>();

	sendMessage(message: PrimaryWsClientMessage): boolean {
		if (!this.isConnected) return false;
		this.sent.push(message);
		return true;
	}

	addMessageConsumer(consumer: WsMessageConsumer): () => void {
		this.consumers.add(consumer);
		return () => this.consumers.delete(consumer);
	}

	onConnectionChange(listener: WsConnectionListener): () => void {
		this.listeners.add(listener);
		return () => this.listeners.delete(listener);
	}

	setConnected(connected: boolean): void {
		const parent: BrowserPreviewParent = {
			isCurrent: () => this.browserPreviewParent === parent,
			probeHeartbeat: () => this.probes.push(parent),
			open: () => {
				const socket = new FakeBrowserPreviewSocket();
				this.children.push(socket);
				return socket as unknown as WebSocket;
			},
		};
		this.browserPreviewParent = connected ? parent : null;
		this.isConnected = connected;
		for (const listener of [...this.listeners]) listener(connected);
	}

	receive(message: object): boolean {
		const data = parsePrimaryWsServerMessage({ ...message });
		if (!data) return false;
		for (const consumer of [...this.consumers]) if (consumer(data, {})) return true;
		return false;
	}
}
