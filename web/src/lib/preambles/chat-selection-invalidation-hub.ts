import type { PreambleId } from '$shared/preambles';

export interface ChatPreambleInvalidation {
	readonly kind: 'selection';
	readonly chatId: string;
	readonly revision: number;
}

export interface ChatPreambleReconnect {
	readonly kind: 'reconnect';
}

export type ChatPreambleSelectionHubEvent = ChatPreambleInvalidation | ChatPreambleReconnect;

type Listener = (event: ChatPreambleSelectionHubEvent) => void;

export class ChatPreambleSelectionInvalidationHub {
	#listeners = new Set<Listener>();

	publish(event: ChatPreambleSelectionHubEvent): void {
		for (const listener of [...this.#listeners]) {
			listener(event);
		}
	}

	publishReconnect(): void {
		this.publish({ kind: 'reconnect' });
	}

	subscribe(listener: Listener): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}
}

export function createChatPreambleSelectionInvalidationHub(): ChatPreambleSelectionInvalidationHub {
	return new ChatPreambleSelectionInvalidationHub();
}

export type { PreambleId };
