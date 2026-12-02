import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { effectiveExecutorId } from '$shared/executors';
import type { QueueEntryAgentSwitch } from '$shared/queue-state';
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
	lastQueuedAgentSwitch,
	sameAgentOwner,
	type AgentOwner,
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
// the last queued switch target, else the durable owner.
export class ConversationAgentTarget {
	// Lives with the conversation runtime rather than a chat view so a pick survives chat
	// switches; it is never persisted.
	readonly pendingHandoffs = new PendingAgentHandoffs();

	constructor(private readonly deps: ConversationAgentTargetDeps) {}

	// Drops a pick whose ownership epoch is stale or whose target the queue already switches to.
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

	// A queued switch without a newer pick shows its target, whose settings cannot be edited
	// until it runs: changes would otherwise land on the owner it replaces.
	executionSettingsLocked(chatId: string | null): boolean {
		if (!chatId || this.pending(chatId)) return false;
		const chat = this.deps.sessions.byId[chatId];
		if (!chat || chat.status === 'draft') return false;
		const queued = lastQueuedAgentSwitch(this.deps.conversationUi.getExecutionControl(chatId));
		return queued !== null && !sameAgentOwner(queued, chat);
	}

	effectiveOwner(chatId: string): AgentOwner {
		const chat = this.deps.sessions.byId[chatId];
		const durable = { agentId: chat?.agentId ?? '', executorId: chat?.executorId };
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
		const queued = lastQueuedAgentSwitch(this.deps.conversationUi.getExecutionControl(chatId));
		if (!queued || sameAgentOwner(queued, durable)) return durable;
		return this.#queuedSwitchSelection(queued, durable);
	}

	#isCurrent(chatId: string, pending: PendingAgentHandoff): boolean {
		const chat = this.deps.sessions.byId[chatId];
		if (!chat || chat.agentOwnershipEpoch !== pending.request.expectedAgentOwnershipEpoch)
			return false;
		return !sameAgentOwner(pending.selection, this.effectiveOwner(chatId));
	}

	// The queue exposes only the target's identity, model, and any new folder, so its settings
	// are shown as the target's defaults.
	#queuedSwitchSelection(
		queued: QueueEntryAgentSwitch,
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
		return {
			executorId,
			projectPath: queued.projectPath ?? durable.projectPath,
			agentId: queued.agentId,
			...model,
			...this.deps.getExecutionDefaults(queued.agentId, executorId),
		};
	}
}
