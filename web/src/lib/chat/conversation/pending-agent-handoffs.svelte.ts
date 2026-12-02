import type { AgentHandoffRequest } from '$shared/chat-command-contracts';
import type { ConversationExecutionSelection } from './conversation-execution-selection.js';

// A handoff picked while the chat could not hand off immediately. It rides on the next
// composer submission; the selection is what the composer displays meanwhile.
export interface PendingAgentHandoff {
	readonly request: AgentHandoffRequest;
	readonly selection: ConversationExecutionSelection;
}

export type PendingAgentHandoffPatch = Partial<
	Pick<
		ConversationExecutionSelection,
		| 'model'
		| 'apiProviderId'
		| 'modelEndpointId'
		| 'modelProtocol'
		| 'permissionMode'
		| 'thinkingMode'
		| 'agentSettings'
	>
>;

// Holds pending handoffs per chat for the client session only. Entries are replaced rather
// than mutated so a submission can clear exactly the request it carried.
export class PendingAgentHandoffs {
	#byChatId = $state.raw<ReadonlyMap<string, PendingAgentHandoff>>(new Map());

	get(chatId: string): PendingAgentHandoff | null {
		return this.#byChatId.get(chatId) ?? null;
	}

	set(chatId: string, pending: PendingAgentHandoff): void {
		const next = new Map(this.#byChatId);
		next.set(chatId, pending);
		this.#byChatId = next;
	}

	patch(chatId: string, patch: PendingAgentHandoffPatch): boolean {
		const current = this.#byChatId.get(chatId);
		if (!current) return false;
		this.set(chatId, {
			request: { ...current.request, target: { ...current.request.target, ...patch } },
			selection: { ...current.selection, ...patch },
		});
		return true;
	}

	// Leaves a newer pick in place when `expected` is the request a settled submission carried.
	discard(chatId: string, expected?: PendingAgentHandoff): void {
		const current = this.#byChatId.get(chatId);
		if (!current || (expected && current !== expected)) return;
		const next = new Map(this.#byChatId);
		next.delete(chatId);
		this.#byChatId = next;
	}

	prune(isCurrent: (chatId: string, pending: PendingAgentHandoff) => boolean): void {
		let next: Map<string, PendingAgentHandoff> | null = null;
		for (const [chatId, pending] of this.#byChatId) {
			if (isCurrent(chatId, pending)) continue;
			next ??= new Map(this.#byChatId);
			next.delete(chatId);
		}
		if (next) this.#byChatId = next;
	}
}
