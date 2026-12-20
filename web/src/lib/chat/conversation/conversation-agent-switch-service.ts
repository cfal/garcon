import type {
	ChatSessionRecord,
	ChatStartupConfig,
	SessionAgentId,
} from '$lib/chat/sessions/chat-session-types';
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
import { isSameAgentDestination, type AgentOwnerLocation } from './effective-agent-owner.js';
import type {
	PendingAgentHandoff,
	PendingAgentHandoffStore,
} from './pending-agent-handoff-store.svelte.js';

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
	restoreEffectiveOwner(chatId: string, modelValue?: string): void;

	effectiveOwner(chatId: string): AgentOwnerLocation;

	handoffMustWait(chatId: string): boolean;
	projectUnavailable(chatId: string): boolean;
	getExecutionDefaults(
		agentId: SessionAgentId,
		executorId?: string,
	): Pick<ConversationExecutionSelection, 'permissionMode' | 'thinkingMode' | 'agentSettings'>;
}

export interface AgentSwitchSelection {
	source?: 'model' | 'executor';
	executorId?: string;
	agentId: SessionAgentId;
	modelValue: string;
}

export class ReviewedSwitchBusy extends ApiError {
	constructor(
		error: ApiError,
		readonly mode: PermissionMode,
	) {
		super(
			error.status,
			error.message,
			error.errorCode,
			error.details,
			error.retryable,
			error.payload,
		);
	}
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
		const stillCurrent = () =>
			version === this.#selectionVersion &&
			this.deps.sessions.selectedChat?.id === chatId &&
			this.deps.sessions.selectedChat.agentOwnershipEpoch === ownershipEpoch;
		const durableExecutorId = effectiveExecutorId(durable.executorId);
		const executorId = effectiveExecutorId(next.executorId ?? this.deps.agentState.executorId);
		const pending = isDraft ? null : this.deps.currentPendingHandoff(chatId);
		const tail = isDraft ? null : this.deps.effectiveOwner(chatId);
		const base = pending?.selection ?? (tail?.projectPath ? tail : durable);
		const baseExecutorId = effectiveExecutorId(
			isDraft ? this.deps.agentState.executorId : base.executorId,
		);
		const switchingExecutor = executorId !== baseExecutorId;
		let { agentId, modelValue } = next;
		let projectPath = base.projectPath ?? durable.projectPath;
		if (
			!isDraft &&
			this.#returnsToEffectiveOwner(
				chatId,
				{ agentId, executorId, projectPath: switchingExecutor ? undefined : projectPath },
				next.source === 'executor' ? undefined : modelValue,
			)
		)
			return;

		let model: ResolvedModelSelection;
		const chooseFolder =
			!isDraft &&
			executorId === durableExecutorId &&
			projectPath === durable.projectPath &&
			this.deps.projectUnavailable(chatId);
		if (switchingExecutor || chooseFolder) {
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
		if (!projectPath || !stillCurrent()) return;

		const draftNow = this.deps.sessions.isDraft(chatId);
		if (
			!draftNow &&
			this.#returnsToEffectiveOwner(chatId, { agentId, executorId, projectPath }, modelValue)
		)
			return;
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
			this.applySelection(selection, modelValue);
			this.deps.sessions.patchDraftStartup(chatId, { ...selection, executorId });
			this.deps.sessions.patchChat(chatId, selection);
			return;
		}
		if (!ownershipEpoch) throw new Error('The chat has no ownership epoch');
		if (
			this.deps.modelCatalogForExecutor(executorId).getAgent(agentId)?.executionPolicy === 'literal'
		) {
			throw new Error(
				'Literal execution agents cannot receive handoffs. Start a new chat instead.',
			);
		}
		const { projectPath: destinationProjectPath, ...target } = selection;
		const request: AgentHandoffRequest = {
			target: { ...target, projectPath: destinationProjectPath },
			expectedAgentOwnershipEpoch: ownershipEpoch,
		};
		const deferred = { request, selection };
		if (this.deps.currentPendingHandoff(chatId) || this.deps.handoffMustWait(chatId)) {
			this.deps.pendingHandoffs.set(chatId, deferred);
			return;
		}

		const sameFolder =
			executorId === durableExecutorId && destinationProjectPath === durable.projectPath;
		try {
			await this.deps.commitHandoff(chatId, sameFolder ? { ...request, target } : request);
		} catch (error) {
			if (!(error instanceof ApiError) || error.errorCode !== 'AGENT_HANDOFF_REQUIRES_IDLE')
				throw error;
			if (!stillCurrent()) return;
			this.deps.pendingHandoffs.set(
				chatId,
				error instanceof ReviewedSwitchBusy
					? {
							selection: { ...selection, permissionMode: error.mode },
							request: { ...request, target: { ...request.target, permissionMode: error.mode } },
						}
					: deferred,
			);
		}
	}

	#returnsToEffectiveOwner(
		chatId: string,
		destination: AgentOwnerLocation,
		modelValue?: string,
	): boolean {
		if (!isSameAgentDestination(this.deps.effectiveOwner(chatId), destination)) return false;
		if (this.deps.currentPendingHandoff(chatId)) {
			this.deps.pendingHandoffs.discard(chatId);
			this.deps.restoreEffectiveOwner(chatId, modelValue);
		}
		return true;
	}

	applySelection(selection: ConversationExecutionSelection, modelValue?: string): void {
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
