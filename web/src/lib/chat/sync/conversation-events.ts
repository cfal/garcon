import type { EventKey, ServerWsMessage } from '$shared/ws-events';
import type { WsConnection } from '$lib/ws/connection.svelte.js';

const conversationTypes = [
	'chat-messages',
	'chat-transcript-replaced',
	'chat-transient-feed-mutation',
	'agent-run-finished',
	'agent-run-failed',
	'chat-session-created',
	'chat-session-stopped',
	'chat-execution-control-updated',
	'chat-operational-notice',
	'ws-fault',
	'chat-title-updated',
	'chat-activity-updated',
	'chat-project-path-updated',
	'chat-session-deleted',
	'chat-read-updated-v1',
	'chat-list-refresh-requested',
] as const satisfies readonly EventKey[];

export type ConversationEvent = Extract<ServerWsMessage, { type: (typeof conversationTypes)[number] }>;

const batchBoundaries = new Set<EventKey>([
	'chat-session-stopped',
	'agent-run-finished',
	'agent-run-failed',
	'chat-transcript-replaced',
	'chat-session-deleted',
]);

interface ConversationReceiver {
	receive(message: ConversationEvent): void;
	flush(): void;
}

export class ConversationEvents {
	readonly #unsubscribe: (() => void)[];
	#receiver: ConversationReceiver | null = null;

	constructor(connection: Pick<WsConnection, 'addMessageConsumer' | 'onMessageType'>) {
		this.#unsubscribe = [
			connection.addMessageConsumer(message => {
				if (message.type === 'chat-processing-updated' && this.#receiver) this.#flush(this.#receiver);
				return false;
			}),
			...conversationTypes.map(type => connection.onMessageType(type, message => this.#deliver(message))),
		];
	}

	#flush(receiver: ConversationReceiver): void {
		try {
			receiver.flush();
		} catch (error) {
			console.error('Conversation batch flush failed', error);
		}
	}

	#deliver(message: ConversationEvent): void {
		const receiver = this.#receiver;
		if (!receiver) return;
		if (batchBoundaries.has(message.type)) this.#flush(receiver);
		receiver.receive(message);
	}

	mount(receiver: ConversationReceiver): () => void {
		this.#receiver = receiver;
		return () => {
			if (this.#receiver === receiver) this.#receiver = null;
			this.#flush(receiver);
		};
	}

	destroy(): void {
		for (const unsubscribe of this.#unsubscribe) unsubscribe();
		this.#receiver = null;
	}
}
