import type { PrimaryWsClientMessage } from '$shared/ws-protocol';
import type {
	PrimaryWsConnectionPort,
	BulkParent,
	WsConnectionListener,
	WsMessageConsumer,
} from '../connection.svelte.js';

class FakeBulkSocket {
	readyState = 1;
	protocol = 'garcon-v1';
	onopen: (() => void) | null = null;
	onclose: (() => void) | null = null;
	onmessage: ((event: { data: string }) => void) | null = null;
	readonly sent: unknown[] = [];
	send(value: string) {
		this.sent.push(JSON.parse(value));
	}
	close() {
		this.readyState = 3;
		this.onclose?.();
	}
	receive(value: unknown) {
		this.onmessage?.({ data: JSON.stringify(value) });
	}
}

export class FakePrimaryConnection implements PrimaryWsConnectionPort {
	bulkParent: BulkParent | null = null;
	readonly children: FakeBulkSocket[] = [];
	attachBulk() {
		const request = this.sent.filter((message) => message.type === 'bulk-ticket-request').at(-1)!;
		this.receive({ type: 'bulk-ticket', requestId: request.requestId, ticket: 'test' });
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
		const parent: BulkParent = {
			isCurrent: () => this.bulkParent === parent,
			open: () => {
				const socket = new FakeBulkSocket();
				this.children.push(socket);
				return socket as unknown as WebSocket;
			},
		};
		this.bulkParent = connected ? parent : null;
		this.isConnected = connected;
		for (const listener of [...this.listeners]) listener(connected);
	}

	receive(message: object): boolean {
		const data = { ...message } as Record<string, unknown>;
		for (const consumer of [...this.consumers]) if (consumer(data, {})) return true;
		return false;
	}
}
