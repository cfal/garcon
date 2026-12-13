import {
	parseBrowserStreamServerMessage,
	type BrowserFrameMessage,
	type BrowserInputEvent,
	type BrowserStreamClientMessage,
	type BrowserStreamServerMessage,
	type BrowserViewport,
} from '$shared/browser';
import type { PrimaryWsConnectionPort } from './connection.svelte.js';

export interface BrowserStreamTarget {
	readonly executorId: string;
	readonly runtimeId: string;
	readonly tabId: string;
}

export type BrowserTabEventMessage = Exclude<BrowserStreamServerMessage, BrowserFrameMessage>;

export interface BrowserTransportOptions {
	connection: PrimaryWsConnectionPort;
	onEvent(message: BrowserTabEventMessage): void;
	onFrame(message: BrowserFrameMessage): void;
	onReconnected?(): void;
}

function watchKey(executorId: string, tabId: string): string {
	return `${executorId}\u0000${tabId}`;
}

export class BrowserTransport {
	connected = $state(false);

	readonly #options: BrowserTransportOptions;
	readonly #watches = new Map<string, BrowserStreamTarget>();
	readonly #removeMessageConsumer: () => void;
	readonly #removeConnectionListener: () => void;
	#destroyed = false;

	constructor(options: BrowserTransportOptions) {
		this.#options = options;
		this.connected = options.connection.isConnected;
		this.#removeMessageConsumer = options.connection.addMessageConsumer((data) => {
			if (typeof data.type !== 'string' || !data.type.startsWith('browser-')) return false;
			if (this.#destroyed) return true;
			const message = parseBrowserStreamServerMessage(data);
			if (message) this.#handleMessage(message);
			return true;
		});
		this.#removeConnectionListener = options.connection.onConnectionChange((connected) => {
			if (this.#destroyed) return;
			this.connected = connected;
			if (!connected) return;
			this.#sendWatches(null);
			this.#options.onReconnected?.();
		});
	}

	isWatching(executorId: string, tabId: string): boolean {
		return this.#watches.has(watchKey(executorId, tabId));
	}

	watch(target: BrowserStreamTarget): void {
		if (this.#destroyed) return;
		this.#watches.set(watchKey(target.executorId, target.tabId), target);
		this.#sendWatch(target);
	}

	unwatch(executorId: string, tabId: string): void {
		if (!this.#watches.delete(watchKey(executorId, tabId))) return;
		this.#send({ type: 'browser-unwatch', executorId, tabId });
	}

	forgetWatches(predicate: (target: BrowserStreamTarget) => boolean): void {
		for (const [key, target] of this.#watches) {
			if (!predicate(target)) continue;
			this.#watches.delete(key);
			this.#send({ type: 'browser-unwatch', executorId: target.executorId, tabId: target.tabId });
		}
	}

	ackFrame(executorId: string, tabId: string, seq: number): boolean {
		if (!this.isWatching(executorId, tabId)) return false;
		return this.#send({ type: 'browser-frame-ack', executorId, tabId, seq });
	}

	sendInput(target: BrowserStreamTarget, event: BrowserInputEvent): boolean {
		return this.#send({
			type: 'browser-input',
			executorId: target.executorId,
			runtimeId: target.runtimeId,
			tabId: target.tabId,
			event,
		});
	}

	resize(target: BrowserStreamTarget, viewport: BrowserViewport): boolean {
		return this.#send({
			type: 'browser-resize',
			executorId: target.executorId,
			runtimeId: target.runtimeId,
			tabId: target.tabId,
			viewport,
		});
	}

	destroy(): void {
		if (this.#destroyed) return;
		for (const target of this.#watches.values()) {
			this.#send({ type: 'browser-unwatch', executorId: target.executorId, tabId: target.tabId });
		}
		this.#destroyed = true;
		this.#watches.clear();
		this.#removeMessageConsumer();
		this.#removeConnectionListener();
		this.connected = false;
	}

	#handleMessage(message: BrowserStreamServerMessage): void {
		if (message.type === 'browser-frame') {
			if (this.isWatching(message.executorId, message.tabId)) this.#options.onFrame(message);
			return;
		}
		this.#options.onEvent(message);
		if (message.type === 'browser-runtime-changed') this.#sendWatches(message.executorId);
	}

	#sendWatches(executorId: string | null): void {
		for (const target of this.#watches.values()) {
			if (executorId === null || target.executorId === executorId) this.#sendWatch(target);
		}
	}

	#sendWatch(target: BrowserStreamTarget): void {
		this.#send({
			type: 'browser-watch',
			executorId: target.executorId,
			runtimeId: target.runtimeId,
			tabId: target.tabId,
		});
	}

	#send(message: BrowserStreamClientMessage): boolean {
		if (this.#destroyed || !this.#options.connection.isConnected) return false;
		return this.#options.connection.sendMessage(message);
	}
}
