import type { AgentHandoffRequest } from '$shared/chat-command-contracts';
import type { ConversationExecutionSelection } from './conversation-execution-selection.js';
import type { ChatQueueState } from '$shared/queue-state';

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
export class PendingAgentHandoffStore {
	#byChatId = $state.raw<ReadonlyMap<string, PendingAgentHandoff>>(new Map());
	// Counts submissions carrying each pick; a pick being sent cannot be edited, since the
	// edit would miss the request and then be dropped once the queue runs the sent target.
	#submissions = $state.raw<ReadonlyMap<PendingAgentHandoff, number>>(new Map());
	#receipts = new WeakMap<PendingAgentHandoff, Set<string>>();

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
		if (!current || this.isSubmitting(current)) return false;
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

	trackReceipt(pending: PendingAgentHandoff, clientMessageId: string): void {
		let receipts = this.#receipts.get(pending);
		if (!receipts) this.#receipts.set(pending, (receipts = new Set()));
		receipts.add(clientMessageId);
	}

	observeQueue(chatId: string, queue: ChatQueueState): void {
		const pending = this.get(chatId);
		const receipts = pending && this.#receipts.get(pending);
		if (!receipts) return;
		const confirms = ({ handoffMessageId }: { handoffMessageId?: string }) =>
			handoffMessageId !== undefined && receipts.has(handoffMessageId);
		if (queue.entries.some(confirms) || queue.recentlyDispatched.some(confirms)) this.discard(chatId, pending);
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

	isSubmitting(pending: PendingAgentHandoff): boolean {
		return this.#submissions.has(pending);
	}

	// Returns an idempotent release for the submission.
	beginSubmission(pending: PendingAgentHandoff): () => void {
		this.#adjustSubmissions(pending, 1);
		let released = false;
		return () => {
			if (released) return;
			released = true;
			this.#adjustSubmissions(pending, -1);
		};
	}

	#adjustSubmissions(pending: PendingAgentHandoff, delta: 1 | -1): void {
		const next = new Map(this.#submissions);
		const count = (next.get(pending) ?? 0) + delta;
		if (count > 0) next.set(pending, count);
		else next.delete(pending);
		this.#submissions = next;
	}
}
