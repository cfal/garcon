import type { AgentTurnCommandResponse } from '$shared/chat-command-contracts';

type TurnReply = Pick<AgentTurnCommandResponse, 'status' | 'chatId' | 'turnId'>;

export interface PendingTurnReply {
	/** Returns whether the acceptance is still current, even if no status needs seeding. */
	apply(response: TurnReply): boolean;
	dispose(): void;
}

interface PendingEvidence {
	terminalTurns: Set<string>;
	stopped: boolean;
}

export class ConversationTurnReplies {
	readonly #pending = new Map<string, Set<PendingEvidence>>();

	constructor(private readonly beginIfIdle: (chatId: string) => void) {}

	track(chatId: string): PendingTurnReply {
		const evidence: PendingEvidence = { terminalTurns: new Set(), stopped: false };
		const pending = this.#pending.get(chatId) ?? new Set<PendingEvidence>();
		pending.add(evidence);
		this.#pending.set(chatId, pending);
		return {
			apply: (response) => {
				if (
					response.status !== 'accepted' || response.chatId !== chatId ||
					!pending.has(evidence) || evidence.stopped || evidence.terminalTurns.has(response.turnId)
				) {
					return false;
				}
				this.beginIfIdle(chatId);
				return true;
			},
			dispose: () => {
				pending.delete(evidence);
				if (!pending.size && this.#pending.get(chatId) === pending) this.#pending.delete(chatId);
			},
		};
	}

	recordTerminal(chatId: string, turnId: string | undefined): void {
		if (!turnId) return;
		for (const evidence of this.#pending.get(chatId) ?? []) evidence.terminalTurns.add(turnId);
	}

	recordStopped(chatId: string): void {
		for (const evidence of this.#pending.get(chatId) ?? []) evidence.stopped = true;
	}

	pendingChatIds(): Iterable<string> {
		return this.#pending.keys();
	}

	clear(): void {
		for (const pending of this.#pending.values()) pending.clear();
		this.#pending.clear();
	}
}
