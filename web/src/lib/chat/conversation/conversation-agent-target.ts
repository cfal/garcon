import type { AgentHandoffRequest, QueueDestination } from '$shared/chat-command-contracts';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { effectiveExecutorId } from '$shared/executors';
import { stableJsonStringify } from '$shared/json';
import type { QueueEntryOwner } from '$shared/queue-state';
import { isChatProcessing } from '$lib/chat/sessions/chat-processing.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import {
	executionSelectionFromProjection,
	hasExecutionSelection,
	type ConversationExecutionSelection,
} from './conversation-execution-selection.js';
import { resolveConversationModelSelection } from './conversation-model-selection.js';
import type { ConversationSubmissionOutcome } from './conversation-submission-outcome.js';
import {
	effectiveTailOwner,
	isSameAgentDestination,
	queuedTailEntry,
	queuedTailOwner,
	type AgentOwnerLocation,
} from './effective-agent-owner.js';
import type {
	PendingAgentHandoffStore,
	PendingAgentHandoff,
	PendingAgentHandoffPatch,
} from './pending-agent-handoff-store.svelte.js';
import { requiresQueuedSubmission } from './submission-classifier.js';

export interface CarriedAgentHandoff {
	readonly request: AgentHandoffRequest;
	trackQueueReceipt(clientMessageId: string): void;
	release(): void;
	settle(outcome: ConversationSubmissionOutcome): ConversationSubmissionOutcome;
}

interface DisplayInputs {
	chat: ChatSessionRecord | undefined;
	pending: PendingAgentHandoff | null;
	// A pinned tail also owns selection when it shares the durable location.
	queued: QueueEntryOwner | null;
}

function sameDisplayInputs(left: DisplayInputs, right: DisplayInputs): boolean {
	return (
		left.chat === right.chat &&
		left.pending === right.pending &&
		(left.queued === right.queued ||
			stableJsonStringify(left.queued) === stableJsonStringify(right.queued))
	);
}

type ModelSelectionCatalog = Parameters<typeof resolveConversationModelSelection>[1];

export interface ConversationAgentTargetDeps {
	readonly sessions: { readonly byId: Readonly<Record<string, ChatSessionRecord>> };
	readonly conversationUi: {
		readonly pendingAgentHandoffs: PendingAgentHandoffStore;
		getExecutionControl(chatId: string | null): ChatExecutionControlState | null;
	};
	modelCatalogForExecutor(executorId: string): ModelSelectionCatalog;
	getExecutionDefaults(
		agentId: string,
		executorId?: string,
	): Pick<ConversationExecutionSelection, 'permissionMode' | 'thinkingMode' | 'agentSettings'>;
}

// Resolves the owner a started chat's next composer message runs on: a pending pick, else
// the owner of the last queued turn, else the durable owner.
export class ConversationAgentTarget {
	get pendingHandoffs(): PendingAgentHandoffStore {
		return this.deps.conversationUi.pendingAgentHandoffs;
	}
	#displayed: {
		chatId: string;
		inputs: DisplayInputs;
		selection: ConversationExecutionSelection | null;
	} | null = null;

	constructor(private readonly deps: ConversationAgentTargetDeps) {}

	pending(chatId: string | null): PendingAgentHandoff | null {
		return chatId && this.deps.sessions.byId[chatId] ? this.pendingHandoffs.get(chatId) : null;
	}

	discard(chatId: string): void {
		this.pendingHandoffs.discard(chatId);
	}

	patchPending(chatId: string, patch: PendingAgentHandoffPatch): boolean {
		return this.pending(chatId) !== null && this.pendingHandoffs.patch(chatId, patch);
	}

	// Attaches the current pick to a submission and freezes it until the submission settles.
	// Settling clears only the pick an accepted submission carried; a rejected or unconfirmed
	// one stays for retry unless a queue receipt confirms that exact submission.
	carry(chatId: string): CarriedAgentHandoff | null {
		const pending = this.pending(chatId);
		if (!pending) return null;
		const release = this.pendingHandoffs.beginSubmission(pending);
		const epoch = this.deps.sessions.byId[chatId]?.agentOwnershipEpoch;
		return {
			// Binds the pick to the ownership the composer showed it against when sent.
			request: epoch ? { ...pending.request, expectedAgentOwnershipEpoch: epoch } : pending.request,
			trackQueueReceipt: (clientMessageId) => this.pendingHandoffs.trackReceipt(pending, clientMessageId),
			release,
			settle: (outcome) => {
				release();
				if (outcome === 'accepted') this.pendingHandoffs.discard(chatId, pending);
				return outcome;
			},
		};
	}

	prune(): void {
		this.pendingHandoffs.prune((chatId) => Boolean(this.deps.sessions.byId[chatId]));
	}

	// A pick being sent, or a queued switch shown without a newer pick, cannot be edited: the
	// edit would miss the sent request or land on the owner the switch replaces.
	executionSettingsLocked(chatId: string | null): boolean {
		if (!chatId) return false;
		const pending = this.pending(chatId);
		return pending ? this.pendingHandoffs.isSubmitting(pending) :
			queuedTailOwner(this.deps.conversationUi.getExecutionControl(chatId)) !== null;
	}

	// The next composer message is meant for another owner than the one running now, so it
	// must not steer the current turn.
	nextMessageChangesOwner(chatId: string): boolean {
		return this.pending(chatId) !== null || this.#ownerSwitchQueued(chatId);
	}

	// A busy chat's message without a pick queues on the queued switch's owner, which the
	// server does not revalidate, so that owner's availability does not gate sending it. A
	// carried pick is validated at enqueue and gates like a direct send.
	inheritsQueuedOwner(chatId: string | null): boolean {
		return (
			chatId !== null &&
			!this.pending(chatId) &&
			this.#ownerSwitchQueued(chatId) &&
			this.handoffMustWait(chatId)
		);
	}

	// Captures what the composer showed before any asynchronous preflight. A pinned
	// submission stays on the queue route even if the displayed tail is removed meanwhile.
	captureQueueDestination(
		chat: ChatSessionRecord,
		selected: boolean,
	): { pinned: boolean; destination: QueueDestination | undefined } {
		const tail = selected ? queuedTailEntry(this.deps.conversationUi.getExecutionControl(chat.id)) : undefined;
		const { agentId, executorId, projectPath } = tail?.owner ?? chat;
		return {
			pinned: tail !== undefined,
			destination: agentId && projectPath
				? { agentId, executorId: effectiveExecutorId(executorId), projectPath, tailEntryId: tail?.id ?? null }
				: undefined,
		};
	}

	effectiveOwner(chatId: string): AgentOwnerLocation {
		const chat = this.deps.sessions.byId[chatId];
		const durable = {
			agentId: chat?.agentId ?? '',
			executorId: chat?.executorId,
			projectPath: chat?.projectPath,
		};
		return effectiveTailOwner(durable, this.deps.conversationUi.getExecutionControl(chatId));
	}

	// Shares the predicate that routes a submission to the queue.
	handoffMustWait(chatId: string): boolean {
		return requiresQueuedSubmission({
			isProcessing: isChatProcessing(this.deps.sessions.byId[chatId]),
			control: this.deps.conversationUi.getExecutionControl(chatId),
		});
	}

	// Returns the previous object while its inputs are unchanged, so queue updates that keep
	// the displayed owner skip rebuilding and the caller's identity check short-circuits.
	displayedSelection(chatId: string): ConversationExecutionSelection | null {
		const inputs = this.#displayInputs(chatId);
		const cached = this.#displayed;
		if (cached?.chatId === chatId && sameDisplayInputs(cached.inputs, inputs)) return cached.selection;
		const selection = this.#buildDisplayedSelection(inputs);
		this.#displayed = { chatId, inputs, selection };
		return selection;
	}

	#displayInputs(chatId: string): DisplayInputs {
		const chat = this.deps.sessions.byId[chatId];
		if (!hasExecutionSelection(chat) || chat.status === 'draft')
			return { chat, pending: null, queued: null };
		const pending = this.pending(chatId);
		const queued = pending
			? null
			: queuedTailOwner(this.deps.conversationUi.getExecutionControl(chatId));
		return { chat, pending, queued };
	}

	#buildDisplayedSelection(inputs: DisplayInputs): ConversationExecutionSelection | null {
		const durable = executionSelectionFromProjection(inputs.chat);
		if (!durable) return null;
		if (inputs.pending) return inputs.pending.selection;
		return inputs.queued ? this.#queuedSwitchSelection(inputs.queued, durable) : durable;
	}

	#ownerSwitchQueued(chatId: string): boolean {
		const chat = this.deps.sessions.byId[chatId];
		if (!chat || chat.status === 'draft') return false;
		return !isSameAgentDestination(this.effectiveOwner(chatId), chat);
	}

	// Shows the endpoint and settings the queued owner will actually run with; fields the
	// queue omits show as the target's defaults.
	#queuedSwitchSelection(
		queued: QueueEntryOwner,
		durable: ConversationExecutionSelection,
	): ConversationExecutionSelection {
		const executorId = effectiveExecutorId(queued.executorId);
		const model = resolveConversationModelSelection(
			{
				agentId: queued.agentId,
				model: queued.model,
				apiProviderId: queued.apiProviderId ?? null,
				modelEndpointId: queued.modelEndpointId ?? null,
				modelProtocol: null,
			},
			this.deps.modelCatalogForExecutor(executorId),
		);
		const defaults = this.deps.getExecutionDefaults(queued.agentId, executorId);
		return {
			executorId,
			projectPath: queued.projectPath ?? durable.projectPath,
			agentId: queued.agentId,
			...model,
			...defaults,
			permissionMode: queued.permissionMode ?? defaults.permissionMode,
			thinkingMode: queued.thinkingMode ?? defaults.thinkingMode,
			agentSettings: queued.agentSettings ?? defaults.agentSettings,
		};
	}
}
