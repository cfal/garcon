import type { ChatSessionRecord, ChatStartupConfig, SessionAgentId } from '$lib/chat/sessions/chat-session-types';
import type { PermissionMode, ThinkingMode } from '$lib/types/chat';
import type { AgentSettingsEnvelope } from '$shared/agent-integration';
import type { ApiProtocol } from '$shared/api-providers';
import { effectiveExecutorId } from '$shared/executors';
import type { ResolvedModelSelection } from '$shared/start-selection';
import { resolveConversationModelSelection } from './conversation-model-selection.js';
import type {
	ExecutorHandoffDestination,
	ExecutorHandoffModel,
} from './executor-handoff-project.svelte.js';
import type { ConversationExecutionSelection } from './conversation-execution-selection.js';
import type { AgentHandoffRequest } from '$shared/chat-command-contracts';
import { ApiError } from '$lib/api/client.js';
import { isSameAgentOwner } from '$shared/agent-owner';
import type { AgentOwnerLocation } from './effective-agent-owner.js';
import type { PendingAgentHandoff, PendingAgentHandoffStore } from './pending-agent-handoff-store.svelte.js';

interface AgentSwitchSessions {
	selectedChat: ChatSessionRecord | null;
	isDraft(chatId: string): boolean;
	patchDraftStartup(chatId: string, patch: Partial<ChatStartupConfig>): void;
	patchChat(chatId: string, patch: Partial<ChatSessionRecord>): void;
}

interface AgentSwitchState extends ResolvedModelSelection {
	executorId: string;
	projectPath: string;
	agentId: SessionAgentId;
	permissionMode: PermissionMode;
	thinkingMode: ThinkingMode;
	setAgentId(agentId: SessionAgentId): void;
	setAgentSettings(settings: AgentSettingsEnvelope): void;
	setModelSelection(selection: {
		model: string;
		apiProviderId: string | null;
		modelEndpointId: string | null;
		modelProtocol: ApiProtocol | null;
	}): void;
}

interface AgentSwitchModelCatalog {
	getAgent(agentId: string): { executionPolicy: 'conversation' | 'literal' } | null;
	selectionFor(
		agentId: SessionAgentId,
		model: string,
		modelEndpointId?: string | null,
	): ResolvedModelSelection | null;
	selectionValueFor(
		agentId: SessionAgentId,
		model: string,
		modelEndpointId?: string | null,
	): string;
}

export interface ConversationAgentSwitchDeps {
	sessions: AgentSwitchSessions;
	agentState: AgentSwitchState;
	modelCatalogForExecutor(executorId: string): AgentSwitchModelCatalog;
	chooseDestination(
		chatId: string,
		executorId: string,
		path: string,
		model: ExecutorHandoffModel,
	): Promise<ExecutorHandoffDestination | null>;
	commitHandoff(chatId: string, handoff: AgentHandoffRequest): Promise<void>;
	pendingHandoffs: Pick<PendingAgentHandoffStore, 'set' | 'discard'>;
	currentPendingHandoff(chatId: string): PendingAgentHandoff | null;
	// The owner once the queue drains: the last queued switch target, else the durable owner.
	effectiveOwner(chatId: string): AgentOwnerLocation;
	// Shares the predicate that routes a submission to the queue.
	handoffMustWait(chatId: string): boolean;
	projectUnavailable(chatId: string): boolean;
	getExecutionDefaults(
		agentId: SessionAgentId,
		executorId?: string,
	): Pick<ConversationExecutionSelection, 'permissionMode' | 'thinkingMode' | 'agentSettings'>;
}

export interface AgentSwitchSelection {
	executorId?: string;
	agentId: SessionAgentId;
	modelValue: string;
}

export class ConversationAgentSwitchService {
	#selectionVersion = 0;
	constructor(private readonly deps: ConversationAgentSwitchDeps) {}

	async switchAgent(chatId: string, next: AgentSwitchSelection): Promise<void> {
		const version = ++this.#selectionVersion;
		const durable = this.deps.sessions.selectedChat;
		if (!durable || durable.id !== chatId) return;
		const isDraft = this.deps.sessions.isDraft(chatId);
		const ownershipEpoch = durable.agentOwnershipEpoch;
		const durableExecutorId = effectiveExecutorId(durable.executorId);
		const executorId = effectiveExecutorId(next.executorId ?? this.deps.agentState.executorId);
		if (!isDraft && this.#returnsToEffectiveOwner(chatId, next.agentId, executorId)) return;

		// Non-draft picks start from the location they would inherit: a pending pick's confirmed
		// destination, else the queued owner's folder when known, else the durable folder.
		const pending = isDraft ? null : this.deps.currentPendingHandoff(chatId);
		const tail = isDraft ? null : this.deps.effectiveOwner(chatId);
		const base = pending?.selection ?? (tail?.projectPath ? tail : durable);
		const baseExecutorId = effectiveExecutorId(
			isDraft ? this.deps.agentState.executorId : base.executorId,
		);
		let agentId = next.agentId;
		let modelValue = next.modelValue;
		let projectPath = base.projectPath ?? durable.projectPath;
		let model: ResolvedModelSelection;
		// Agents that cannot update their project path have no other in-place recovery
		// from an unavailable folder, so a switch away from one also chooses a folder.
		const chooseFolder =
			!isDraft && projectPath === durable.projectPath && this.deps.projectUnavailable(chatId);
		if (executorId !== baseExecutorId || chooseFolder) {
			if (executorId === durableExecutorId) projectPath = durable.projectPath;
			const current = this.deps.agentState;
			const catalog = this.deps.modelCatalogForExecutor(current.executorId);
			if (agentId === current.agentId && modelValue === current.model) {
				model = resolveConversationModelSelection(current, catalog);
			} else {
				model = catalog.selectionFor(agentId, modelValue) ?? {
					model: modelValue,
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				};
			}
			const destination = await this.deps.chooseDestination(chatId, executorId, projectPath, {
				agentId,
				...model,
			});
			if (!destination) return;
			projectPath = destination.projectPath;
			model = destination.selection;
			agentId = destination.selection.agentId;
			modelValue = this.deps
				.modelCatalogForExecutor(executorId)
				.selectionValueFor(agentId, model.model, model.modelEndpointId);
		} else {
			const resolved = this.deps
				.modelCatalogForExecutor(executorId)
				.selectionFor(agentId, modelValue);
			if (!resolved) return;
			model = resolved;
		}
		if (
			version !== this.#selectionVersion ||
			!projectPath ||
			this.deps.sessions.selectedChat?.id !== chatId ||
			this.deps.sessions.selectedChat.agentOwnershipEpoch !== ownershipEpoch
		)
			return;
		// A draft that started while the destination dialog was open is handed off, not patched.
		const draftNow = this.deps.sessions.isDraft(chatId);
		if (!draftNow && this.#returnsToEffectiveOwner(chatId, agentId, executorId)) return;
		const defaults = this.deps.getExecutionDefaults(agentId, executorId);
		const selection: ConversationExecutionSelection = {
			executorId,
			projectPath,
			agentId,
			model: model.model,
			apiProviderId: model.apiProviderId,
			modelEndpointId: model.modelEndpointId,
			modelProtocol: model.modelProtocol,
			permissionMode: defaults.permissionMode,
			thinkingMode: defaults.thinkingMode,
			agentSettings: defaults.agentSettings,
		};

		if (draftNow) {
			this.#applyAgentState(selection, modelValue);
			this.deps.sessions.patchDraftStartup(chatId, { ...selection, executorId });
			this.deps.sessions.patchChat(chatId, selection);
			return;
		}
		if (!ownershipEpoch) throw new Error('The chat has no ownership epoch');
		if (this.deps.modelCatalogForExecutor(executorId).getAgent(agentId)?.executionPolicy === 'literal') {
			throw new Error('Literal execution agents cannot receive handoffs. Start a new chat instead.');
		}
		const { projectPath: destinationProjectPath, ...target } = selection;
		// An immediate handoff lets the server keep the durable folder on the same executor.
		const namesFolder =
			executorId !== durableExecutorId || destinationProjectPath !== durable.projectPath;
		const handoff: AgentHandoffRequest = {
			target: { ...target, ...(namesFolder ? { projectPath: destinationProjectPath } : {}) },
			expectedAgentOwnershipEpoch: ownershipEpoch,
		};
		// A pending pick always names its location: it is resolved when sent, or when its entry
		// heads the queue, against whatever owner is current by then.
		const deferred = {
			request: {
				target: { ...target, executorId, projectPath: destinationProjectPath },
				expectedAgentOwnershipEpoch: ownershipEpoch,
			},
			selection,
		};
		// Once a pick is pending, later picks replace it rather than committing, so the composer
		// never switches owner underneath a selection the user is still composing against.
		if (this.deps.currentPendingHandoff(chatId) || this.deps.handoffMustWait(chatId)) {
			this.deps.pendingHandoffs.set(chatId, deferred);
			return;
		}
		try {
			await this.deps.commitHandoff(chatId, handoff);
		} catch (error) {
			// Work admitted by another client since the local idle check defers the pick too.
			if (!(error instanceof ApiError) || error.errorCode !== 'AGENT_HANDOFF_REQUIRES_IDLE') throw error;
			if (version === this.#selectionVersion &&
				this.deps.sessions.selectedChat?.id === chatId &&
				this.deps.sessions.selectedChat.agentOwnershipEpoch === ownershipEpoch) {
				this.deps.pendingHandoffs.set(chatId, deferred);
			}
		}
	}

	#returnsToEffectiveOwner(chatId: string, agentId: string, executorId: string): boolean {
		if (!isSameAgentOwner(this.deps.effectiveOwner(chatId), { agentId, executorId })) return false;
		this.deps.pendingHandoffs.discard(chatId);
		return true;
	}

	#applyAgentState(selection: ConversationExecutionSelection, modelValue?: string): void {
		const { agentState } = this.deps;
		agentState.executorId = effectiveExecutorId(selection.executorId);
		agentState.projectPath = selection.projectPath ?? '';
		const modelCatalog = this.deps.modelCatalogForExecutor(agentState.executorId);
		agentState.setAgentId(selection.agentId);
		agentState.setModelSelection({
			model:
				modelValue ??
				modelCatalog.selectionValueFor(
					selection.agentId,
					selection.model,
					selection.modelEndpointId,
				),
			apiProviderId: selection.apiProviderId,
			modelEndpointId: selection.modelEndpointId,
			modelProtocol: selection.modelProtocol,
		});
		agentState.permissionMode = selection.permissionMode;
		agentState.thinkingMode = selection.thinkingMode;
		agentState.setAgentSettings(selection.agentSettings);
	}
}
