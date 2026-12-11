import type { PrimaryWsClientMessage } from '$shared/ws-protocol';
import type {
	PrimaryWsConnectionPort,
	WsConnectionListener,
	WsMessageConsumer,
} from '../connection.svelte.js';

export class FakePrimaryConnection implements PrimaryWsConnectionPort {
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
		this.isConnected = connected;
		for (const listener of [...this.listeners]) listener(connected);
	}

	receive(message: object): boolean {
		const data = { ...message } as Record<string, unknown>;
		for (const consumer of [...this.consumers]) if (consumer(data, {})) return true;
		return false;
	}
}
