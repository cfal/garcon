import { isSameAgentOwner } from '$shared/agent-owner';
import type { AgentHandoffRequest } from '$shared/chat-command-contracts';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { effectiveExecutorId } from '$shared/executors';
import type { QueueEntryOwner } from '$shared/queue-state';
import { isChatProcessing } from '$lib/chat/sessions/chat-processing.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import {
	executionSelectionFromProjection,
	type ConversationExecutionSelection,
} from './conversation-execution-selection.js';
import { resolveConversationModelSelection } from './conversation-model-selection.js';
import type { ConversationSubmissionOutcome } from './conversation-submission-outcome.js';
import {
	effectiveTailOwner,
	lastQueuedOwner,
	type AgentOwnerLocation,
} from './effective-agent-owner.js';
import {
	PendingAgentHandoffs,
	type PendingAgentHandoff,
	type PendingAgentHandoffPatch,
} from './pending-agent-handoffs.svelte.js';
import { requiresQueuedSubmission } from './submission-classifier.js';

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
	readonly pendingHandoffs = new PendingAgentHandoffs();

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

	// Clears only the pick an accepted submission carried; a rejected or unconfirmed one stays
	// for retry, and one that did land is dropped once the queue or owner reflects it.
	settle(
		chatId: string,
		carried: PendingAgentHandoff | null,
		outcome: ConversationSubmissionOutcome,
	): ConversationSubmissionOutcome {
		if (carried && outcome === 'accepted') this.pendingHandoffs.discard(chatId, carried);
		return outcome;
	}

	prune(): void {
		this.pendingHandoffs.prune((chatId, pending) => this.#isCurrent(chatId, pending));
	}

	// Binds the carried pick to the ownership the composer showed it against when sent.
	submittedRequest(chatId: string, pending: PendingAgentHandoff): AgentHandoffRequest {
		const epoch = this.deps.sessions.byId[chatId]?.agentOwnershipEpoch;
		return epoch ? { ...pending.request, expectedAgentOwnershipEpoch: epoch } : pending.request;
	}

	// A queued switch without a newer pick shows its target, whose settings cannot be edited
	// until it runs: changes would otherwise land on the owner it replaces.
	executionSettingsLocked(chatId: string | null): boolean {
		return chatId !== null && !this.pending(chatId) && this.#ownerSwitchQueued(chatId);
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

	displayedSelection(chatId: string): ConversationExecutionSelection | null {
		const chat = this.deps.sessions.byId[chatId];
		const durable = executionSelectionFromProjection(chat);
		if (!durable || chat?.status === 'draft') return durable;
		const pending = this.pending(chatId);
		if (pending) return pending.selection;
		const queued = lastQueuedOwner(this.deps.conversationUi.getExecutionControl(chatId));
		if (!queued || isSameAgentOwner(queued, durable)) return durable;
		return this.#queuedSwitchSelection(queued, durable);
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

	// Shows the modes the queued owner will actually run with; the queue omits agent settings
	// and modes the handoff left unset, which then show as the target's defaults.
	#queuedSwitchSelection(
		queued: QueueEntryOwner,
		durable: ConversationExecutionSelection,
	): ConversationExecutionSelection {
		const executorId = effectiveExecutorId(queued.executorId);
		const model = resolveConversationModelSelection(
			{
				agentId: queued.agentId,
				model: queued.model,
				apiProviderId: null,
				modelEndpointId: null,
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
		};
	}
}
