import { isSameAgentOwner } from '$shared/agent-owner';
import type { AgentHandoffRequest } from '$shared/chat-command-contracts';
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
	queuedTailOwner,
	type AgentOwnerLocation,
} from './effective-agent-owner.js';
import {
	PendingAgentHandoffStore,
	type PendingAgentHandoff,
	type PendingAgentHandoffPatch,
} from './pending-agent-handoff-store.svelte.js';
import { requiresQueuedSubmission } from './submission-classifier.js';

export interface CarriedAgentHandoff {
	readonly request: AgentHandoffRequest;
	release(): void;
	settle(outcome: ConversationSubmissionOutcome): ConversationSubmissionOutcome;
}

interface DisplayInputs {
	chat: ChatSessionRecord | undefined;
	pending: PendingAgentHandoff | null;
	// Present only when it differs from the durable owner.
	queued: QueueEntryOwner | null;
}

function sameQueuedOwner(left: QueueEntryOwner | null, right: QueueEntryOwner | null): boolean {
	if (left === right) return true;
	if (!left || !right) return false;
	const { agentSettings: leftSettings, ...leftFields } = left;
	const { agentSettings: rightSettings, ...rightFields } = right;
	const keys = new Set([...Object.keys(leftFields), ...Object.keys(rightFields)]);
	for (const key of keys) {
		if (leftFields[key as keyof typeof leftFields] !== rightFields[key as keyof typeof rightFields])
			return false;
	}
	return (
		leftSettings === rightSettings ||
		stableJsonStringify(leftSettings ?? null) === stableJsonStringify(rightSettings ?? null)
	);
}

function sameDisplayInputs(left: DisplayInputs, right: DisplayInputs): boolean {
	return (
		left.chat === right.chat &&
		left.pending === right.pending &&
		sameQueuedOwner(left.queued, right.queued)
	);
}

type ModelSelectionCatalog = Parameters<typeof resolveConversationModelSelection>[1];

export interface ConversationAgentTargetDeps {
	readonly sessions: { readonly byId: Readonly<Record<string, ChatSessionRecord>> };
	readonly conversationUi: {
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
	// Lives with the conversation runtime rather than a chat view so a pick survives chat
	// switches; it is never persisted.
	readonly pendingHandoffs = new PendingAgentHandoffStore();
	#displayed: {
		chatId: string;
		inputs: DisplayInputs;
		selection: ConversationExecutionSelection | null;
	} | null = null;

	constructor(private readonly deps: ConversationAgentTargetDeps) {}

	// Drops a pick whose target the queue already runs on. An ownership change in between, such
	// as an earlier queued switch committing, keeps it: the user still sees and means it.
	pending(chatId: string | null): PendingAgentHandoff | null {
		if (!chatId) return null;
		const pending = this.pendingHandoffs.get(chatId);
		return pending && this.#isCurrent(chatId, pending) ? pending : null;
	}

	discard(chatId: string): void {
		this.pendingHandoffs.discard(chatId);
	}

	patchPending(chatId: string, patch: PendingAgentHandoffPatch): boolean {
		return this.pending(chatId) !== null && this.pendingHandoffs.patch(chatId, patch);
	}

	// Attaches the current pick to a submission and freezes it until the submission settles.
	// Settling clears only the pick an accepted submission carried; a rejected or unconfirmed
	// one stays for retry, and one that did land is dropped once the queue or owner reflects it.
	carry(chatId: string): CarriedAgentHandoff | null {
		const pending = this.pending(chatId);
		if (!pending) return null;
		const release = this.pendingHandoffs.beginSubmission(pending);
		const epoch = this.deps.sessions.byId[chatId]?.agentOwnershipEpoch;
		return {
			// Binds the pick to the ownership the composer showed it against when sent.
			request: epoch ? { ...pending.request, expectedAgentOwnershipEpoch: epoch } : pending.request,
			release,
			settle: (outcome) => {
				release();
				if (outcome === 'accepted') this.pendingHandoffs.discard(chatId, pending);
				return outcome;
			},
		};
	}

	prune(): void {
		this.pendingHandoffs.prune((chatId, pending) => this.#isCurrent(chatId, pending));
	}

	// A pick being sent, or a queued switch shown without a newer pick, cannot be edited: the
	// edit would miss the sent request or land on the owner the switch replaces.
	executionSettingsLocked(chatId: string | null): boolean {
		if (!chatId) return false;
		const pending = this.pending(chatId);
		return pending ? this.pendingHandoffs.isSubmitting(pending) : this.#ownerSwitchQueued(chatId);
	}

	// The next composer message is meant for another owner than the one running now, so it
	// must not steer the current turn.
	nextMessageChangesOwner(chatId: string): boolean {
		return this.pending(chatId) !== null || this.#ownerSwitchQueued(chatId);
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
		return { chat, pending, queued: queued && !isSameAgentOwner(queued, chat) ? queued : null };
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
		return !isSameAgentOwner(this.effectiveOwner(chatId), chat);
	}

	#isCurrent(chatId: string, pending: PendingAgentHandoff): boolean {
		if (!this.deps.sessions.byId[chatId]) return false;
		return !isSameAgentOwner(pending.selection, this.effectiveOwner(chatId));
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
