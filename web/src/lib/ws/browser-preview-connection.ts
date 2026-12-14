import { createRandomId } from '$lib/utils/random-id';
import { GARCON_WS_PROTOCOL } from '$shared/ws-auth';
import {
	parseBrowserPreviewServerMessage,
	parsePrimaryWsServerMessage,
	type BrowserPreviewClientMessage,
	type BrowserPreviewServerMessage,
} from '$shared/ws-protocol';
import type { BrowserPreviewParent, PairedConnectionPort } from './connection.svelte.js';

export interface BrowserPreviewReceipt {
	isCurrent(): boolean;
	markDelivered(): void;
	send(message: BrowserPreviewClientMessage): void;
}

const ATTACH_TIMEOUT = 10_000;
export type BrowserPreviewStatus = 'idle' | 'connecting' | 'live' | 'reconnecting' | 'unavailable';
const MAX_RETRY = 30_000;
const IDLE_GRACE = 1000;
const UNAVAILABLE_AFTER_FAILURES = 4;
const MIN_RETRY = 250;

export class BrowserPreviewConnection {
	readonly #connection: PairedConnectionPort;
	readonly #receive: (message: BrowserPreviewServerMessage, receipt: BrowserPreviewReceipt) => void;
	readonly #unsubscribe: () => void;
	#parent: BrowserPreviewParent | null = null;
	#socket: WebSocket | null = null;
	#request: string | null = null;
	#timer: ReturnType<typeof setTimeout> | null = null;
	#retry = MIN_RETRY;

	#active = false;
	#receivedFrame = false;
	readonly #blocked = new WeakSet<BrowserPreviewParent>();
	#idle: ReturnType<typeof setTimeout> | null = null;
	#failures = 0;
	readonly #status: (status: BrowserPreviewStatus) => void;
	readonly #visibility = () => {
		if (document.hidden) this.stop();
		else if (this.#active) this.setDemand(true);
	};

	constructor(
		connection: PairedConnectionPort,
		receive: (message: BrowserPreviewServerMessage, receipt: BrowserPreviewReceipt) => void,
		status: (status: BrowserPreviewStatus) => void,
	) {
		this.#connection = connection;
		this.#status = status;
		if (typeof document !== 'undefined')
			document.addEventListener('visibilitychange', this.#visibility);
		this.#receive = receive;
		this.#unsubscribe = connection.addMessageConsumer((data) => {
			if (typeof data.type !== 'string' || !data.type.startsWith('browser-preview-')) return false;
			const message = parsePrimaryWsServerMessage(data);
			if (
				message?.type !== 'browser-preview-ticket' &&
				message?.type !== 'browser-preview-retired' &&
				message?.type !== 'browser-preview-ticket-refused'
			)
				return true;
			if (this.#request !== message.requestId || !this.#parent?.isCurrent()) return true;
			if (message.type === 'browser-preview-retired') this.#lost(this.#parent);
			else if (!this.#socket) {
				if (message.type === 'browser-preview-ticket-refused')
					this.#lost(this.#parent, message.retryAfterMs);
				else this.#attach(this.#parent, message.ticket);
			}
			return true;
		});
	}

	setDemand(active: boolean): void {
		this.#active = active;
		const parent = this.#connection.browserPreviewParent;
		if (!parent?.isCurrent() || (typeof document !== 'undefined' && document.hidden))
			return this.stop();
		if (!active) {
			if (this.#parent !== parent || !this.#socket || this.#socket.readyState !== WebSocket.OPEN)
				return this.stop();
			this.#status('idle');
			this.#idle ??= setTimeout(() => this.stop(), IDLE_GRACE);
			return;
		}
		if (this.#parent === parent) {
			if (this.#idle) {
				clearTimeout(this.#idle);
				this.#idle = null;
				this.#reportOpen();
			}
			return;
		}
		this.stop();
		if (this.#blocked.has(parent)) return;
		this.#parent = parent;
		this.#status('connecting');
		this.#requestTicket(parent);
	}

	stop(): void {
		this.#reset();
		this.#parent = null;
		this.#retry = MIN_RETRY;
		this.#failures = 0;
		this.#status('idle');
	}

	destroy(): void {
		this.stop();
		if (typeof document !== 'undefined')
			document.removeEventListener('visibilitychange', this.#visibility);
		this.#unsubscribe();
	}

	#requestTicket(parent: BrowserPreviewParent): void {
		if (parent !== this.#parent || !parent.isCurrent()) return;
		this.#request = createRandomId();
		this.#timer = setTimeout(() => this.#lost(parent), ATTACH_TIMEOUT);
		if (
			!this.#connection.sendMessage({
				type: 'browser-preview-ticket-request',
				requestId: this.#request,
			})
		)
			this.#lost(parent);
	}

	#attach(parent: BrowserPreviewParent, ticket: string): void {
		let socket: WebSocket;
		try {
			socket = parent.open(ticket);
			socket.binaryType = 'arraybuffer';
		} catch {
			this.#lost(parent);
			return;
		}
		this.#socket = socket;
		const current = () => this.#parent === parent && parent.isCurrent() && socket === this.#socket;
		const lost = () => {
			if (current()) this.#lost(parent);
		};
		let stable = false;
		const resetAfterProgress = () => {
			if (!stable || !this.#receivedFrame || !this.#failures) return;
			this.#retry = MIN_RETRY;
			this.#failures = 0;
		};
		const receipt: BrowserPreviewReceipt = {
			isCurrent: () =>
				current() && socket.readyState === WebSocket.OPEN && socket.protocol === GARCON_WS_PROTOCOL,
			markDelivered: () => {
				if (this.#receivedFrame || !receipt.isCurrent()) return;
				this.#receivedFrame = true;
				this.#status('live');
				resetAfterProgress();
			},
			send: (message) => {
				if (!receipt.isCurrent()) return;
				try {
					socket.send(JSON.stringify(message));
				} catch {
					lost();
				}
			},
		};
		socket.onopen = () => {
			if (!current()) return;
			if (!receipt.isCurrent()) return lost();
			this.#reportOpen();
			if (this.#timer) clearTimeout(this.#timer);
			this.#timer = setTimeout(() => {
				if (!receipt.isCurrent()) return;
				stable = true;
				resetAfterProgress();
			}, ATTACH_TIMEOUT);
		};
		socket.onmessage = ({ data }) => {
			if (!receipt.isCurrent()) return;
			const message = parseBrowserPreviewServerMessage(data);
			if (!message) return lost();
			if (!this.#active) return;
			this.#receive(message, receipt);
		};
		socket.onclose = ({ code }) => {
			if (!current()) return;
			if (code === 4001 || code === 4002) {
				this.#blocked.add(parent);
				this.stop();
				if (this.#active) parent.probeHeartbeat();
			} else lost();
		};
	}

	#reportOpen(): void {
		this.#status(
			!this.#receivedFrame && this.#failures >= UNAVAILABLE_AFTER_FAILURES ? 'unavailable' : 'live',
		);
	}

	#lost(parent: BrowserPreviewParent, retryAfterMs = 0): void {
		if (parent !== this.#parent) return;
		if (!this.#active || !parent.isCurrent()) return this.stop();
		this.#reset();
		this.#status(++this.#failures >= UNAVAILABLE_AFTER_FAILURES ? 'unavailable' : 'reconnecting');
		const ceiling = Math.min(MAX_RETRY, this.#retry * 2);
		const delay = (ceiling / 2) * (1 + Math.random());
		this.#retry = ceiling;
		this.#timer = setTimeout(() => this.#requestTicket(parent), Math.max(delay, retryAfterMs));
	}

	#reset(): void {
		this.#receivedFrame = false;
		if (this.#idle) clearTimeout(this.#idle);
		this.#idle = null;
		if (this.#timer) clearTimeout(this.#timer);
		this.#timer = null;
		this.#request = null;
		const socket = this.#socket;
		this.#socket = null;
		if (!socket) return;
		socket.onopen = socket.onmessage = socket.onerror = socket.onclose = null;
		socket.close();
	}
}
