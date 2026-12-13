import { createRandomId } from '$lib/utils/random-id';
import { GARCON_WS_PROTOCOL } from '$shared/ws-auth';
import {
	parseBulkServerMessage,
	parsePrimaryWsServerMessage,
	type BulkClientMessage,
	type BulkServerMessage,
} from '$shared/ws-protocol';
import type { BulkParent, PairedConnectionPort } from './connection.svelte.js';

export interface BulkReceipt {
	isCurrent(): boolean;
	send(message: BulkClientMessage): void;
}

const ATTACH_TIMEOUT = 10_000;
const MAX_RETRY = 5000;
const MIN_RETRY = 250;

export class BulkConnection {
	readonly #connection: PairedConnectionPort;
	readonly #receive: (message: BulkServerMessage, receipt: BulkReceipt) => void;
	readonly #unsubscribe: () => void;
	#parent: BulkParent | null = null;
	#socket: WebSocket | null = null;
	#request: string | null = null;
	#timer: ReturnType<typeof setTimeout> | null = null;
	#retry = MIN_RETRY;

	constructor(
		connection: PairedConnectionPort,
		receive: (message: BulkServerMessage, receipt: BulkReceipt) => void,
	) {
		this.#connection = connection;
		this.#receive = receive;
		this.#unsubscribe = connection.addMessageConsumer((data) => {
			if (data.type !== 'bulk-ticket' && data.type !== 'bulk-retired') return false;
			const message = parsePrimaryWsServerMessage(data);
			if (message?.type !== 'bulk-ticket' && message?.type !== 'bulk-retired') return true;
			if (this.#request !== message.requestId || !this.#parent?.isCurrent()) return true;
			if (message.type === 'bulk-retired') this.#lost(this.#parent);
			else if (!this.#socket) this.#attach(this.#parent, message.ticket);
			return true;
		});
	}

	setDemand(active: boolean): void {
		const parent = active ? this.#connection.bulkParent : null;
		if (this.#parent === parent) return;
		this.#reset();
		this.#parent = parent;
		this.#retry = MIN_RETRY;
		if (parent) this.#requestTicket(parent);
	}

	destroy(): void {
		this.setDemand(false);
		this.#unsubscribe();
	}

	#requestTicket(parent: BulkParent): void {
		if (parent !== this.#parent || !parent.isCurrent()) return;
		this.#request = createRandomId();
		this.#timer = setTimeout(() => this.#lost(parent), ATTACH_TIMEOUT);
		if (!this.#connection.sendMessage({ type: 'bulk-ticket-request', requestId: this.#request }))
			this.#lost(parent);
	}

	#attach(parent: BulkParent, ticket: string): void {
		let socket: WebSocket;
		try {
			socket = parent.open(ticket);
		} catch {
			this.#lost(parent);
			return;
		}
		this.#socket = socket;
		const current = () => this.#parent === parent && parent.isCurrent() && socket === this.#socket;
		const lost = () => {
			if (current()) this.#lost(parent);
		};
		const receipt: BulkReceipt = {
			isCurrent: () =>
				current() && socket.readyState === WebSocket.OPEN && socket.protocol === GARCON_WS_PROTOCOL,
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
			if (this.#timer) clearTimeout(this.#timer);
			this.#timer = setTimeout(() => {
				if (current()) this.#retry = MIN_RETRY;
			}, ATTACH_TIMEOUT);
		};
		socket.onmessage = ({ data }) => {
			if (!receipt.isCurrent()) return;
			let message: BulkServerMessage | null;
			try {
				message = parseBulkServerMessage(JSON.parse(data));
			} catch {
				return lost();
			}
			if (!message) return lost();
			this.#receive(message, receipt);
		};
		socket.onclose = socket.onerror = lost;
	}

	#lost(parent: BulkParent): void {
		if (parent !== this.#parent) return;
		this.#reset();
		if (!parent.isCurrent()) return;
		const ceiling = Math.min(MAX_RETRY, this.#retry * 2);
		const delay = (ceiling / 2) * (1 + Math.random());
		this.#retry = Math.min(MAX_RETRY, this.#retry * 2);
		this.#timer = setTimeout(() => this.#requestTicket(parent), delay);
	}

	#reset(): void {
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
