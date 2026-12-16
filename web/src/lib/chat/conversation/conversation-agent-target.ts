import type { AgentHandoffRequest, QueueDestination } from '$shared/chat-command-contracts';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { effectiveExecutorId } from '$shared/executors';
import { stableJsonStringify } from '$shared/json';
import type { QueueEntryOwner } from '$shared/queue-state';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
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
	queueDestination,
	queuedTailEntry,
	canSteerQueuedEntry,
	queuedComposerOwner,
	restoringQueuedSettings,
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

export interface DisplayedExecutionSelection extends ConversationExecutionSelection {
	modelValue?: string;
}

interface DisplayInputs {
	chat: ChatSessionRecord | undefined;
	pending: PendingAgentHandoff | null;
	queued: QueueEntryOwner | null;
	modelValue?: string;
}

function sameDisplayInputs(left: DisplayInputs, right: DisplayInputs): boolean {
	return (
		left.chat === right.chat &&
		left.pending === right.pending &&
		left.modelValue === right.modelValue &&
		(left.queued === right.queued ||
			stableJsonStringify(left.queued) === stableJsonStringify(right.queued))
	);
}

type ModelSelectionCatalog = Pick<ModelCatalogStore, 'selectionFor' | 'selectionValueFor'>;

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


export class ConversationAgentTarget {
	get pendingHandoffs(): PendingAgentHandoffStore {
		return this.deps.conversationUi.pendingAgentHandoffs;
	}
	#displayed: {
		chatId: string;
		inputs: DisplayInputs;
		selection: DisplayedExecutionSelection | null;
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



	carry(chatId: string): CarriedAgentHandoff | null {
		const pending = this.pending(chatId);
		if (!pending) return null;
		const release = this.pendingHandoffs.beginSubmission(pending);
		const epoch = this.deps.sessions.byId[chatId]?.agentOwnershipEpoch;
		return {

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

	reconcilePending(chatId: string): void {
		const pending = this.pending(chatId);
		const chat = this.deps.sessions.byId[chatId];
		if (pending && chat && isSameAgentDestination(pending.selection, chat) &&
			isSameAgentDestination(pending.selection, this.effectiveOwner(chatId))) {
			this.pendingHandoffs.discard(chatId, pending);
		}
	}

	prune(): void {
		this.pendingHandoffs.prune((chatId) => Boolean(this.deps.sessions.byId[chatId]));
	}


	executionSettingsLocked(chatId: string | null): boolean {
		if (!chatId) return false;
		const pending = this.pending(chatId);
		return pending ? this.pendingHandoffs.isSubmitting(pending) : !this.showsActiveAgentSettings(chatId);
	}

	showsActiveAgentSettings(chatId: string): boolean {
		const { pending, queued } = this.#displayInputs(chatId);
		return !pending && !queued;
	}

	restoringSettings(chatId: string | null): boolean {
		if (!chatId || this.pending(chatId)) return false;
		const chat = this.deps.sessions.byId[chatId];
		return hasExecutionSelection(chat) && restoringQueuedSettings(
			this.deps.conversationUi.getExecutionControl(chatId), chat,
		);
	}


	nextMessageChangesOwner(chatId: string): boolean {
		const tail = queuedTailEntry(this.deps.conversationUi.getExecutionControl(chatId));
		return this.pending(chatId) !== null ||
			Boolean(tail && !canSteerQueuedEntry(tail, this.deps.sessions.byId[chatId] ?? null));
	}



	inheritsQueuedOwner(chatId: string | null): boolean {
		return (
			chatId !== null &&
			!this.pending(chatId) &&
			!this.restoringSettings(chatId) &&
			this.#ownerSwitchQueued(chatId) &&
			this.handoffMustWait(chatId)
		);
	}


	captureQueueDestination(
		chat: ChatSessionRecord,
		selected: boolean,
	): { pinned: boolean; destination: QueueDestination | undefined } {
		const tail = selected ? queuedTailEntry(this.deps.conversationUi.getExecutionControl(chat.id)) : undefined;
		return { pinned: tail !== undefined, destination: queueDestination(chat, tail) };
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

	handoffMustWait(chatId: string): boolean {
		return requiresQueuedSubmission({
			isProcessing: isChatProcessing(this.deps.sessions.byId[chatId]),
			control: this.deps.conversationUi.getExecutionControl(chatId),
		});
	}


	displayedSelection(chatId: string): DisplayedExecutionSelection | null {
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
			: queuedComposerOwner(this.deps.conversationUi.getExecutionControl(chatId), chat);
		const modelValue = queued
			? this.deps.modelCatalogForExecutor(queued.executorId).selectionValueFor(
				queued.agentId, queued.model, queued.modelEndpointId ?? null,
			)
			: undefined;
		return { chat, pending, queued, modelValue };
	}

	#buildDisplayedSelection(inputs: DisplayInputs): DisplayedExecutionSelection | null {
		const durable = executionSelectionFromProjection(inputs.chat);
		if (!durable) return null;
		if (inputs.pending) return inputs.pending.selection;
		if (!inputs.queued) return durable;
		return { ...this.#queuedSwitchSelection(inputs.queued, durable), modelValue: inputs.modelValue };
	}

	#ownerSwitchQueued(chatId: string): boolean {
		const chat = this.deps.sessions.byId[chatId];
		if (!chat || chat.status === 'draft') return false;
		return !isSameAgentDestination(this.effectiveOwner(chatId), chat);
	}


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
				modelProtocol: queued.modelProtocol ?? null,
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
