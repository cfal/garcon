import { stableJsonStringify } from '$shared/json';
import type { PermissionDestination } from '$shared/permission-review';
import {
	inheritLocation,
	permissionDestination,
	type CatalogLookup,
} from './permission-review.svelte.js';
import type { AgentHandoffRequest } from '$shared/chat-command-contracts';
import type { ConversationExecutionSelection } from './conversation-execution-selection.js';
import type { ChatQueueState } from '$shared/queue-state';

export interface PendingAgentHandoff {
	readonly choice?: {
		source: PermissionDestination;
		target: PermissionDestination;
		tailId: string | null;
	} | null;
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

export class PendingAgentHandoffStore {
	#byChatId = $state.raw<ReadonlyMap<string, PendingAgentHandoff>>(new Map());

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

	patch(
		chatId: string,
		patch: PendingAgentHandoffPatch,
		evidence?: {
			catalog: CatalogLookup;
			source: PermissionDestination | null;
			tailId: string | null;
		},
	): boolean {
		const current = this.#byChatId.get(chatId);
		if (!current || this.isSubmitting(current)) return false;
		const selection = { ...current.selection, ...patch };
		const target =
			evidence?.source &&
			permissionDestination(inheritLocation(selection, evidence.source), evidence.catalog);
		const choice =
			target && evidence?.source
				? { target, source: evidence.source, tailId: evidence.tailId }
				: null;
		this.set(chatId, {
			choice:
				patch.permissionMode ||
				stableJsonStringify(current.choice ?? null) === stableJsonStringify(choice)
					? choice
					: null,
			request: { ...current.request, target: { ...current.request.target, ...patch } },
			selection,
		});
		return true;
	}

	discard(chatId: string, expected?: PendingAgentHandoff): void {
		const current = this.#byChatId.get(chatId);
		if (!current || (expected && current !== expected)) return;
		const next = new Map(this.#byChatId);
		next.delete(chatId);
		this.#byChatId = next;
	}

	trackReceipt(pending: PendingAgentHandoff, clientMessageId: string): void {
		let receipts = this.#receipts.get(pending);
		if (!receipts) {
			receipts = new Set();
			this.#receipts.set(pending, receipts);
		}
		receipts.add(clientMessageId);
	}

	observeQueue(chatId: string, queue: ChatQueueState): void {
		const pending = this.get(chatId);
		const receipts = pending && this.#receipts.get(pending);
		if (!receipts) return;
		const confirms = ({ handoffMessageId }: { handoffMessageId?: string }) =>
			handoffMessageId !== undefined && receipts.has(handoffMessageId);
		if (queue.entries.some(confirms) || queue.recentlyDispatched.some(confirms))
			this.discard(chatId, pending);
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
