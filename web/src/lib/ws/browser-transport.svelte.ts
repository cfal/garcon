import {
	parseBrowserStreamServerMessage,
	type BrowserFrameMessage,
	type BrowserInputEvent,
	type BrowserStreamClientMessage,
	type BrowserStreamServerMessage,
	type BrowserViewport,
} from '$shared/browser';
import { isBrowserPreviewControlType } from '$shared/ws-protocol';
import { createRandomId } from '$lib/utils/random-id';
import type { PairedConnectionPort } from './connection.svelte.js';
import {
	BrowserPreviewConnection,
	type BrowserPreviewStatus,
} from './browser-preview-connection.js';

export type { BrowserPreviewStatus };

export interface BrowserStreamTarget {
	readonly executorId: string;
	readonly runtimeId: string;
	readonly tabId: string;
}

export type BrowserTabEventMessage = BrowserStreamServerMessage;
export type ResizeResult = Extract<BrowserStreamServerMessage, { type: 'browser-resize-result' }>;
export interface ViewerFrame extends BrowserFrameMessage {
	isCurrent(): boolean;
	consume(): void;
}

export interface BrowserTransportOptions {
	connection: PairedConnectionPort;
	onEvent(message: BrowserTabEventMessage): void;
	onFrame(message: ViewerFrame): void;
	onReconnected?(): void;
}

function watchKey(executorId: string, tabId: string): string {
	return `${executorId}\u0000${tabId}`;
}

export class BrowserTransport {
	connected = $state(false);
	#previewStatus = $state<BrowserPreviewStatus>('idle');
	get previewStatus(): BrowserPreviewStatus {
		return this.#previewStatus;
	}

	readonly #options: BrowserTransportOptions;
	readonly #watches = new Map<string, BrowserStreamTarget & { watchId: string }>();
	readonly #preview: BrowserPreviewConnection;
	readonly #removeMessageConsumer: () => void;
	readonly #removeConnectionListener: () => void;
	#destroyed = false;

	constructor(options: BrowserTransportOptions) {
		this.#options = options;
		this.connected = options.connection.isConnected;
		this.#preview = new BrowserPreviewConnection(
			options.connection,
			(frame, receipt) => {
				const { executorId, runtimeId, tabId, watchId, seq } = frame;
				const key = watchKey(executorId, tabId);
				const watch = this.#watches.get(key);
				if (watch?.watchId !== watchId || watch.runtimeId !== runtimeId) return;
				receipt.markDelivered();
				let consumed = false;
				const isCurrent = () =>
					!consumed && this.#watches.get(key) === watch && receipt.isCurrent();
				options.onFrame({
					...frame,
					isCurrent,
					consume: () => {
						if (!isCurrent()) return;
						consumed = true;
						receipt.send({ type: 'browser-frame-ack', executorId, runtimeId, tabId, watchId, seq });
					},
				});
			},
			(status) => {
				this.#previewStatus = status;
			},
		);
		this.#removeMessageConsumer = options.connection.addMessageConsumer((data) => {
			if (
				typeof data.type !== 'string' ||
				!data.type.startsWith('browser-') ||
				isBrowserPreviewControlType(data.type)
			)
				return false;
			if (this.#destroyed) return true;
			const message = parseBrowserStreamServerMessage(data);
			if (message) this.#handleMessage(message);
			return true;
		});
		this.#removeConnectionListener = options.connection.onConnectionChange((connected) => {
			if (this.#destroyed) return;
			this.connected = connected;
			this.#preview.stop();
			if (!connected) return;
			this.#sendWatches(null);
			this.#preview.setDemand(this.#watches.size > 0);
			this.#options.onReconnected?.();
		});
	}

	isWatching(executorId: string, tabId: string): boolean {
		return this.#watches.has(watchKey(executorId, tabId));
	}

	watch(target: BrowserStreamTarget): void {
		if (this.#destroyed) return;
		this.#sendWatch(target);
		this.#preview.setDemand(true);
	}

	unwatch(executorId: string, tabId: string): void {
		const key = watchKey(executorId, tabId);
		const watch = this.#watches.get(key);
		if (!watch) return;
		this.#watches.delete(key);
		this.#send({ type: 'browser-unwatch', executorId, tabId, watchId: watch.watchId });
		if (!this.#watches.size) this.#preview.setDemand(false);
	}

	forgetWatches(predicate: (target: BrowserStreamTarget) => boolean): void {
		for (const target of this.#watches.values()) {
			if (predicate(target)) this.unwatch(target.executorId, target.tabId);
		}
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

	resize(target: BrowserStreamTarget, viewport: BrowserViewport, resizeId: string): boolean {
		return this.#send({
			type: 'browser-resize',
			resizeId,
			executorId: target.executorId,
			runtimeId: target.runtimeId,
			tabId: target.tabId,
			viewport,
		});
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.forgetWatches(() => true);
		this.#preview.destroy();
		this.#destroyed = true;
		this.#watches.clear();
		this.#removeMessageConsumer();
		this.#removeConnectionListener();
		this.connected = false;
	}

	#handleMessage(message: BrowserStreamServerMessage): void {
		this.#options.onEvent(message);
		if (message.type === 'browser-runtime-changed') this.#sendWatches(message.executorId);
	}

	#sendWatches(executorId: string | null): void {
		for (const target of this.#watches.values()) {
			if (executorId === null || target.executorId === executorId) this.#sendWatch(target);
		}
	}

	#sendWatch(target: BrowserStreamTarget): void {
		const watchId = createRandomId();
		this.#watches.set(watchKey(target.executorId, target.tabId), { ...target, watchId });
		this.#send({
			type: 'browser-watch',
			watchId,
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
