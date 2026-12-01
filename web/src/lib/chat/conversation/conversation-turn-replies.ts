export interface PendingTurnReply {
	beginTurn(turnId: string, chatId?: string): boolean;
	dispose(): void;
}

export class ConversationTurnReplies {
	readonly #pending = new Map<string, Set<Set<string>>>();

	constructor(private readonly beginTurn: (chatId: string) => void) {}

	track(chatId: string): PendingTurnReply {
		const seen = new Set<string>();
		const pending = this.#pending.get(chatId) ?? new Set<Set<string>>();
		pending.add(seen);
		this.#pending.set(chatId, pending);
		return {
			beginTurn: (turnId, acceptedChatId = chatId) => {
				if (!pending.has(seen) || (acceptedChatId === chatId && seen.has(turnId))) {
					return false;
				}
				this.beginTurn(acceptedChatId);
				return true;
			},
			dispose: () => {
				pending.delete(seen);
				if (!pending.size && this.#pending.get(chatId) === pending) this.#pending.delete(chatId);
			},
		};
	}

	recordTerminal(chatId: string, turnId: string | undefined): void {
		if (!turnId) return;
		for (const seen of this.#pending.get(chatId) ?? []) seen.add(turnId);
	}

	pendingChatIds(): Iterable<string> {
		return this.#pending.keys();
	}

	clear(): void {
		for (const pending of this.#pending.values()) pending.clear();
		this.#pending.clear();
	}
}
