import {
	steerShortcutRejectionNotice,
	steerSubmissionRejection,
} from './steer-submission-policy.js';
import { freshSession, handoffChat } from '$lib/api/chats.js';
import { literalInputFormat } from '$shared/input-format';
import type { ChatDraftSnapshot } from '../composer/chat-draft-store.svelte.js';
import type { AgentMetadata } from '$lib/agents/model-catalog-store.svelte.js';
import {
	planSubmission,
	planAfterCommand,
	type DeliveryPlan,
	type SubmissionBlockReason,
} from './submission-plan.js';
import { createClientCommandId } from '$lib/chat/conversation/client-command-id.js';
import type { PermissionMode, ThinkingMode } from '$shared/chat-modes';
import type { AgentSettingDescriptor } from '$shared/agent-integration';
import type { JsonValue } from '$shared/json';
import type {
	PermissionDecisionPayload,
	QueueEntryPlacement,
	AgentHandoffCommandResponse,
} from '$shared/chat-command-contracts';
import type { QueueEntry, QueueEntryOwner } from '$shared/queue-state';
import {
	ConversationAgentSwitchService,
	type AgentSwitchSelection,
} from '$lib/chat/conversation/conversation-agent-switch-service.js';
import {
	ConversationSlashCommandService,
	type ConversationForkSource,
} from '$lib/chat/conversation/conversation-slash-command-service.js';
import { ConversationQueueController } from '$lib/chat/conversation/conversation-queue-controller.svelte.js';
import { ConversationSettingsController } from '$lib/chat/conversation/conversation-settings-controller.svelte.js';
import { requestInterruptAndSend, requestTurnStop } from './conversation-turn-stop.js';
import {
	loadChatTranscript,
	type TranscriptActivationOptions,
} from './conversation-transcript-activation.js';
import { activateDraftStartup } from './conversation-draft-startup.js';
import { HandoffForkConfirmationState } from './handoff-fork-confirmation.svelte.js';
import { NativeSessionRecovery } from './native-session-recovery.svelte.js';
import { ConversationClearController } from './conversation-clear-controller.svelte.js';
import { ExecutorHandoffProjectState } from './executor-handoff-project.svelte.js';
import { ConversationPermissionService } from './conversation-permission-service.js';
import { AcceptedInputSubmissionService } from '$lib/chat/conversation/accepted-input-submission-service.js';
import type { ConversationSubmissionOutcome } from '$lib/chat/conversation/conversation-submission-outcome.js';
import {
	resolveSubmissionReadiness,
	resolveSubmissionSelection,
	type SubmissionReadinessInput,
	type SubmissionSelection,
} from './submission-readiness.js';
import type { ChatSessionRecord } from '../sessions/chat-session-types.js';
import { classifySubmission, type AcceptedInputRoute } from '$lib/chat/conversation/submission-classifier.js';
import {
	ConversationAgentTarget,
	type DisplayedExecutionSelection,
	type CarriedAgentHandoff,
} from './conversation-agent-target.js';
import type { PendingAgentHandoff } from './pending-agent-handoff-store.svelte.js';
import {
	errorDetail,
	prepareChatImages,
} from '$lib/chat/conversation/conversation-submission-helpers.js';
import {
	type SubmissionContext,
	clearOwnedComposer,
	restoreSubmissionComposer,
	rejectMissingDraftStartup,
	rejectUnavailableDraftStart,
	restoreAutomaticStartDraft,
	submitDraftRoute,
	submitQueueRoute,
	submitRunRoute,
	submitSteerRoute,
} from '$lib/chat/conversation/submission-routes.js';
import * as m from '$lib/paraglide/messages.js';
import {
	executionSelectionFromProjection,
	sameExecutionProjection,
	type ConversationExecutionSelection,
} from './conversation-execution-selection.js';
import { ApiError } from '$lib/api/client.js';
import { CommandOutcomeUnknownError } from './idempotent-command.js';
import { waitForSubmission, failedSubmissionCheck } from './submission-wait.js';
import { resolveConversationModelSelection } from './conversation-model-selection.js';
import { isCustomProviderSelectionAvailable } from '$lib/agents/provider-selection.js';
import { chatCommandTarget } from '$lib/chat/composer/slash-commands.js';
import type {
	SessionControllerDeps,
	SessionTranscriptLoadTarget,
	PanelTranscriptSnapshotLoader,
} from './conversation-session-controller-types.js';
export type { SessionControllerDeps } from './conversation-session-controller-types.js';

interface ReadyEntry {
	text: string;
	agent: AgentMetadata | null;
	commandAgent: AgentMetadata | null;
	isSelected: boolean;
	selection: SubmissionSelection;
	startup: SubmissionContext['startup'];
}

interface CapturedDelivery {
	handoff: PendingAgentHandoff | null;
	context: SubmissionContext;
}

type ScriptPolicyPreflightOutcome = 'ready' | 'no-op' | 'rejected';

export class ConversationSessionController {
	#lastChatId: string | null = null;
	#pendingDirectAdmissions = $state.raw<ReadonlyMap<string, symbol>>(new Map());
	readonly #slashCommands: ConversationSlashCommandService;
	readonly #agentSwitch: ConversationAgentSwitchService;
	readonly #acceptedInputs: AcceptedInputSubmissionService;
	readonly #queue: ConversationQueueController;
	readonly #settings: ConversationSettingsController;
	readonly #permissions: ConversationPermissionService;
	#observedExecutionProjection: DisplayedExecutionSelection | undefined;
	readonly #agentTarget: ConversationAgentTarget;
	readonly #handoffForkConfirmation = new HandoffForkConfirmationState();
	readonly executorHandoff: ExecutorHandoffProjectState;
	readonly recovery: NativeSessionRecovery;
	readonly clearHistory: ConversationClearController;

	constructor(private deps: SessionControllerDeps) {
		this.recovery = new NativeSessionRecovery(
			deps,
			(chatId) => this.isDirectAdmissionPending(chatId),
			(chatId, binding) =>
				this.#commitHandoff(chatId, binding.agentOwnershipEpoch, (clientRequestId) =>
					freshSession({ chatId, clientRequestId, binding }),
				),
		);
		this.clearHistory = new ConversationClearController({
			chatState: deps.chatState,
			composerState: deps.composerState,
			sessions: deps.sessions,
			hasCatalogChat: (chatId) => deps.sessions.byId[chatId] !== undefined,
		});
		this.executorHandoff = new ExecutorHandoffProjectState((executorId, selection) => {
			const catalog = deps.modelCatalogForExecutor(executorId);
			if (!deps.canSubmitToExecutor(executorId) || !catalog.isValidated) return false;
			const target = this.executorHandoff.target;
			const isDraft = target !== null && deps.sessions.isDraft(target.chatId);
			if (!isDraft && catalog.getAgent(selection.agentId)?.executionPolicy === 'literal')
				return false;
			return Boolean(
				catalog.getModelForSelection(selection.agentId, selection.model, selection.modelEndpointId),
			);
		});
		this.#acceptedInputs = new AcceptedInputSubmissionService();
		const agentTarget = new ConversationAgentTarget(deps);
		this.#agentTarget = agentTarget;
		this.#slashCommands = this.#createSlashCommands();
		this.#agentSwitch = this.#createAgentSwitch();
		const acceptedInputs = this.#acceptedInputs;
		const agentSwitch = this.#agentSwitch;
		this.#queue = new ConversationQueueController({
			get sessions() {
				return deps.sessions;
			},
			get chatState() {
				return deps.chatState;
			},
			get composerState() {
				return deps.composerState;
			},
			get conversationUi() {
				return deps.conversationUi;
			},
			get acceptedInputs() {
				return acceptedInputs;
			},
		});
		const queue = this.#queue;
		this.#permissions = new ConversationPermissionService({
			deps,
			acceptedInputs,
			get queue() {
				return queue;
			},
			executionSelectionForChat: (chatId) => this.#executionSelectionForChat(chatId),
			showsActiveAgentSettings: (chatId) => agentTarget.showsActiveAgentSettings(chatId),
		});
		this.#settings = new ConversationSettingsController({
			get sessions() {
				return deps.sessions;
			},
			get agentState() {
				return deps.agentState;
			},
			get modelCatalog() {
				return deps.modelCatalog;
			},
			get chatState() {
				return deps.chatState;
			},
			get agentSwitch() {
				return agentSwitch;
			},
			pendingAgentSelection: agentTarget,
		});
	}

	#createSlashCommands() {
		const { deps } = this;
		return new ConversationSlashCommandService(
			{
				sessions: deps.sessions,
				moveChatToBoundary: deps.moveChatToBoundary,
				chatState: deps.chatState,
				composerState: deps.composerState,
				trackTurnReply: (id) => deps.trackTurnReply(id),
				modelCatalogForExecutor: (id) => deps.modelCatalogForExecutor(id),
				navigation: deps.navigation,
				scrollToBottom: () => deps.scrollToBottom(),
				refetchTranscript: (chatId) => loadChatTranscript(this.deps, chatId),
				refreshForkSource: async (chatId, executorId) => {
					await Promise.allSettled([
						deps.sessions.quietRefreshChats(),
						deps.modelCatalogForExecutor(executorId).syncWithServer({ force: true }),
						deps.sessions.selectedChatId === chatId &&
							loadChatTranscript(this.deps, chatId, { restoreBottom: false }),
					]);
				},
				pendingSettings: (id) => deps.sessions.settingsMutations.pendingFor(id),
				confirmHandoffFork: (reason) => this.#handoffForkConfirmation.ask(reason),
			},
			this.#acceptedInputs,
		);
	}

	#createAgentSwitch() {
		const { deps } = this;
		const agentTarget = this.#agentTarget;
		return new ConversationAgentSwitchService({
			sessions: deps.sessions,
			agentState: deps.agentState,
			modelCatalogForExecutor: (executorId) => deps.modelCatalogForExecutor(executorId),
			chooseDestination: (chatId, executorId, path, model) =>
				this.executorHandoff.ask(chatId, executorId, path, model),
			commitHandoff: (chatId, handoff) =>
				this.#commitHandoff(chatId, handoff.expectedAgentOwnershipEpoch, (clientRequestId) =>
					handoffChat({ chatId, clientRequestId, handoff }),
				),
			pendingHandoffs: agentTarget.pendingHandoffs,
			currentPendingHandoff: (chatId) => agentTarget.pending(chatId),
			restoreEffectiveOwner: (chatId, modelValue) => {
				this.#reconcileExecutionSelection(chatId);
				if (
					modelValue &&
					modelValue !== deps.agentState.model &&
					!agentTarget.restoringSettings(chatId)
				)
					this.#settings.handleModelChange(modelValue);
			},
			effectiveOwner: (chatId) => agentTarget.effectiveOwner(chatId),

			handoffMustWait: (chatId) =>
				this.isDirectAdmissionPending(chatId) || agentTarget.handoffMustWait(chatId),
			projectUnavailable: (chatId) => deps.isProjectUnavailable?.(chatId) ?? false,
			getExecutionDefaults: deps.getExecutionDefaults,
		});
	}

	pendingAgentHandoff(chatId: string | null): PendingAgentHandoff | null {
		return this.#agentTarget.pending(chatId);
	}

	discardPendingAgentHandoff(chatId: string): void {
		this.#agentTarget.discard(chatId);
	}

	executionSettingsLocked(chatId: string | null): boolean {
		return this.#agentTarget.executionSettingsLocked(chatId);
	}

	restoringQueuedSettings(chatId: string | null): boolean {
		return this.#agentTarget.restoringSettings(chatId);
	}

	inheritsQueuedOwner(chatId: string | null): boolean {
		return this.#agentTarget.inheritsQueuedOwner(chatId);
	}

	displayedSelection(chatId: string | null): ConversationExecutionSelection | null {
		return chatId ? this.#agentTarget.displayedSelection(chatId) : null;
	}

	reconcileDisplayedSelection(): void {
		this.#reconcileExecutionSelection(this.deps.sessions.selectedChatId);
	}

	#executionSelectionForChat(chatId: string): ConversationExecutionSelection | null {
		const selection = executionSelectionFromProjection(this.deps.sessions.byId[chatId]);
		if (!selection) return null;
		return {
			...selection,
			...resolveConversationModelSelection(
				selection,
				this.deps.modelCatalogForExecutor(selection.executorId ?? 'local'),
			),
		};
	}

	async #commitHandoff(
		chatId: string,
		expectedEpoch: string,
		submit: (clientRequestId: string) => Promise<AgentHandoffCommandResponse>,
	): Promise<void> {
		const admission = this.#claimDirectAdmission(chatId);
		if (!admission) throw new Error(m.chat_notice_handoff_requires_idle());
		const clientRequestId = createClientCommandId();
		try {
			const pendingSettings = this.deps.sessions.settingsMutations.pendingFor(chatId);
			if (pendingSettings && !(await pendingSettings)) return;
			const response = await submit(clientRequestId);
			const current = this.deps.sessions.byId[chatId];
			if (current?.agentOwnershipEpoch === expectedEpoch) {
				this.deps.sessions.reconcileAcceptedHandoffProjection(response.chat);
			} else {
				await this.deps.sessions.quietRefreshChats();
			}
			this.#reconcileExecutionSelection(chatId);
		} catch (error) {
			const uncertain =
				!(error instanceof ApiError) ||
				error.status >= 500 ||
				error.errorCode === 'OWNERSHIP_TRANSFER_PENDING';
			if (uncertain || (error instanceof ApiError && error.errorCode === 'STALE_CHAT_OWNERSHIP')) {
				await this.deps.sessions.quietRefreshChats().catch(() => undefined);
				this.#reconcileExecutionSelection(chatId);
			}
			throw uncertain ? new CommandOutcomeUnknownError({ cause: error }) : error;
		} finally {
			this.#releaseDirectAdmission(chatId, admission);
		}
	}

	#resetSelectionState(): void {
		const { deps } = this;
		this.#observedExecutionProjection = undefined;
		deps.chatState.activateChat(null);
		deps.conversationUi.activateTransientFeed(null);
		deps.setIsViewportPinnedToBottom(true);
		deps.setInitialBottomRestorePending(null);
	}

	#reconcileExecutionSelection(chatId: string | null): void {
		if (!chatId || chatId !== this.deps.sessions.selectedChatId) return;
		this.#agentTarget.reconcilePending(chatId);
		const displayed = this.#agentTarget.displayedSelection(chatId) ?? undefined;
		const previous = this.#observedExecutionProjection;
		if (
			previous?.modelValue === displayed?.modelValue &&
			sameExecutionProjection(previous, displayed)
		)
			return;
		this.#observedExecutionProjection = displayed;
		if (displayed) this.#agentSwitch.applySelection(displayed, displayed.modelValue);
	}

	handleChatSwitchIfChanged(chatId: string | null): void {
		this.#agentTarget.prune();
		if (this.executorHandoff.target && this.executorHandoff.target.chatId !== chatId)
			this.executorHandoff.cancel();
		this.clearHistory.retireWithoutCatalogAuthority();
		if (chatId === this.#lastChatId) {
			this.#reconcileExecutionSelection(chatId);
			return;
		}
		this.clearHistory.handleChatSwitch(chatId);
		if (chatId && !this.deps.sessions.byId[chatId]) return;
		if (this.#lastChatId) {
			this.deps.composerState.saveDraft(this.#lastChatId);
		}
		this.#lastChatId = chatId;
		this.handleChatSwitch(chatId);
	}

	handleChatSwitch(chatId: string | null): void {
		const { deps } = this;
		if (!chatId) {
			this.#resetSelectionState();
			return;
		}

		const selected = deps.sessions.byId[chatId];
		if (!selected?.projectPath) {
			this.#resetSelectionState();
			return;
		}

		const preservesMountedPresentation = deps.chatState.hasMountedPresentation(chatId);
		if (!preservesMountedPresentation) {
			deps.setInitialBottomRestorePending(selected.status === 'draft' ? null : chatId);
		}

		const restored = deps.chatState.activateChat(chatId);
		if (!preservesMountedPresentation && restored) {
			requestAnimationFrame(() => deps.scrollToBottom());
		}

		deps.conversationUi.activateTransientFeed(chatId);
		if (!preservesMountedPresentation) deps.setIsViewportPinnedToBottom(true);

		this.#observedExecutionProjection = undefined;
		this.#reconcileExecutionSelection(chatId);

		if (selected.status === 'draft') {
			deps.composerState.restoreDraft(chatId);
			activateDraftStartup(deps, chatId, selected.projectPath, (startupChatId, text, images) =>
				this.#startDraft(startupChatId, text, images),
			);
			return;
		}

		deps.lifecycle.applyProcessingPhase(chatId, deps.sessions.processingPhase(chatId));
		deps.composerState.restoreDraft(chatId);
		void this.#queue.startControlRefresh(chatId);

		if (
			selected.lastActivityAt &&
			(!selected.lastReadAt || selected.lastReadAt < selected.lastActivityAt)
		) {
			deps.readReceiptOutbox.enqueue(chatId, selected.lastActivityAt);
			deps.sessions.patchLastReadAt(chatId, selected.lastActivityAt);
		}

		this.loadChat(chatId, {
			minimumMessageLimit: restored?.count ?? 0,
			restoreBottom: !preservesMountedPresentation,
		});
	}

	async loadChat(chatId: string, options: TranscriptActivationOptions = {}): Promise<void> {
		try {
			await loadChatTranscript(this.deps, chatId, options);
		} catch {}
	}

	async loadPanelChat(
		chatId: string,
		transcript: SessionTranscriptLoadTarget,
		loadPanelSnapshot: PanelTranscriptSnapshotLoader,
		options: TranscriptActivationOptions = {},
	): Promise<void> {
		try {
			await loadChatTranscript(
				this.deps,
				chatId,
				{ ...options, restoreBottom: false },
				transcript,
				loadPanelSnapshot,
			);
		} catch {}
	}

	isDirectAdmissionPending(chatId: string | null): boolean {
		return chatId !== null && this.#pendingDirectAdmissions.has(chatId);
	}

	#claimDirectAdmission(chatId: string): symbol | null {
		if (this.#pendingDirectAdmissions.has(chatId)) return null;
		const barrier = Symbol(chatId);
		const next = new Map(this.#pendingDirectAdmissions);
		next.set(chatId, barrier);
		this.#pendingDirectAdmissions = next;
		return barrier;
	}

	#releaseDirectAdmission(chatId: string, barrier: symbol): void {
		if (this.#pendingDirectAdmissions.get(chatId) !== barrier) return;
		const next = new Map(this.#pendingDirectAdmissions);
		next.delete(chatId);
		this.#pendingDirectAdmissions = next;
	}

	#scriptPolicyPreflight(
		chatId: string,
		draftRevision: number | undefined,
		agentOwnershipEpoch: string | null,
	): Promise<ScriptPolicyPreflightOutcome> | null {
		const { sessions, composerState } = this.deps;
		const pending = waitForSubmission<ScriptPolicyPreflightOutcome>(
			{ scriptPolicy: chatId },
			{
				chat: () => Boolean(sessions.byId[chatId]),
				ownership: () => sessions.byId[chatId].agentOwnershipEpoch === agentOwnershipEpoch,
				selection: () => draftRevision === undefined || sessions.selectedChatId === chatId,
				draft: () => draftRevision === undefined || composerState.draftRevision(chatId) === draftRevision,
			},
			failure => failure === 'write' ? 'rejected' : failure ? 'no-op' : 'ready',
		);
		if (!pending) return null;
		const admission = this.#claimDirectAdmission(chatId);
		if (!admission) return Promise.resolve('no-op');
		return pending.finally(() => this.#releaseDirectAdmission(chatId, admission));
	}

	#submissionReadiness(
		chat: ChatSessionRecord,
		selection: SubmissionSelection,
		input: Pick<SubmissionReadinessInput, 'caller' | 'text' | 'attachmentCount' | 'commandTarget'>,
	) {
		const executorId = selection.executorId ?? 'local';
		const catalog = this.deps.modelCatalogForExecutor(executorId);
		const agent = catalog.getAgent(selection.agentId ?? '');
		const readiness = resolveSubmissionReadiness({
			...input,
			chat,
			selection,
			transformPending: false,
			unsupportedAttachments: false,
			directAdmissionPending: this.isDirectAdmissionPending(chat.id),
			restoringQueuedSettings: input.commandTarget !== 'controller' && this.restoringQueuedSettings(chat.id),
			inheritsQueuedOwner: input.commandTarget === null &&
				this.deps.sessions.selectedChatId === chat.id && this.inheritsQueuedOwner(chat.id),
			hasPendingHandoff: this.deps.sessions.selectedChatId === chat.id && this.pendingAgentHandoff(chat.id) !== null,
			agentAvailable: Boolean(agent),
			executionPolicy: agent?.executionPolicy ?? null,
			executorReady: this.deps.canSubmitToExecutor(executorId),
			executorHasSnapshot: this.deps.hasExecutorSnapshot(),
			catalogValidated: catalog.isValidated,
			providerAvailable: isCustomProviderSelectionAvailable(catalog, selection),
		});
		return { readiness, agent };
	}

	submitForChat(chatId: string): Promise<ConversationSubmissionOutcome> {
		return this.#submitInputForChat(chatId);
	}

	async #startDraft(chatId: string, text: string, images: File[]): Promise<ConversationSubmissionOutcome> {
		const outcome = await this.#submitInputForChat(chatId, { text, images });
		if (outcome === 'rejected' && this.deps.sessions.byId[chatId]?.status === 'draft') {
			restoreAutomaticStartDraft(this.deps, chatId, text, images);
		}
		return outcome;
	}

	async #submitInputForChat(
		chatId: string,
		automatic?: { text: string; images: File[] },
	): Promise<ConversationSubmissionOutcome> {
		const { deps } = this;
		const original = deps.sessions.byId[chatId];
		if (!original?.projectPath) return 'no-op';
		const ownsComposer = !automatic;
		const caller = automatic ? 'automatic-start' : 'composer';
		const chat = { ...original };
		const transcript = deps.chatState.captureSubmissionTranscript(chatId);
		const shownNotices = deps.chatState.noticeRevisionForChat(chatId);
		const draft = deps.composerState.draftSnapshot(chatId);
		const text = automatic?.text ?? draft.text;
		const files = [...(automatic?.images ?? draft.attachments)];
		this.#reconcileExecutionSelection(chatId);
		const entry = this.#planEntry(chat, caller, text, files.length);
		if (entry.kind === 'blocked') return this.#blockedSubmission(chatId, entry.reason);
		if (entry.kind === 'clear') {
			this.clearHistory.request(chatId, true);
			return 'no-op';
		}
		const captured = this.#captureDelivery(chat, entry, transcript, draft, ownsComposer);
		const preflight = this.#scriptPolicyPreflight(
			chatId, ownsComposer ? draft.revision : undefined, chat.agentOwnershipEpoch,
		);
		if (preflight) {
			const outcome = await preflight;
			if (outcome !== 'ready') return outcome;
		}
		const resolution = entry.kind === 'command'
			? this.#dispatchCommand(captured.context, entry, files)
			: { kind: 'continue' as const, content: entry.text };
		if (resolution.kind === 'handled') deps.chatState.clearLocalNoticesForChat(chatId, shownNotices);
		const { handoff, context } = captured;
		const plan = planAfterCommand({
			resolution,
			literal: context.contentMode === 'literal',
			isDraft: chat.status === 'draft',
			startup: context.startup,
			handoffChanged: resolution.kind === 'continue' && handoff !== null &&
				(this.pendingAgentHandoff(chatId) !== handoff || this.#agentTarget.pendingHandoffs.isSubmitting(handoff)),
			activeTurn: original.status === 'running' && original.isProcessing,
		});
		switch (plan.kind) {
			case 'handled': return plan.outcome;
			case 'blocked': return this.#blockedSubmission(chatId, plan.reason);
			case 'steer':
				return submitSteerRoute(deps, this.#acceptedInputs, { ...context, text: text.trim(), content: plan.content });
			case 'draft':
			case 'send':
				return this.#deliverSubmission(captured, plan, files, entry.isSelected);
		}
	}

	#planEntry(
		chat: ChatSessionRecord,
		caller: SubmissionReadinessInput['caller'],
		text: string,
		attachmentCount: number,
	) {
		const { deps } = this;
		const isDraft = chat.status === 'draft';
		const draftStartup = deps.sessions.startupByChatId[chat.id];
		const startup = draftStartup && { ...draftStartup };
		const catalog = deps.modelCatalogForExecutor(chat.executorId ?? 'local');
		const owner = isDraft ? null : catalog.getAgent(chat.agentId);
		const commandTarget = isDraft
			? null
			: chatCommandTarget(text, owner?.executionPolicy, catalog.supportsFork(chat.agentId));
		const isSelected = deps.sessions.selectedChatId === chat.id;
		const selection = resolveSubmissionSelection(chat, isSelected ? deps.agentState : null, commandTarget, startup);
		const { readiness, agent } = this.#submissionReadiness(chat, selection, {
			caller, text, attachmentCount, commandTarget,
		});
		const commandAgent = isDraft ? agent : owner;
		const plan = planSubmission({
			caller, text, attachmentCount, isDraft, startup, readiness,
			literalOwner: commandAgent?.executionPolicy === 'literal',
			literalInput: agent?.executionPolicy === 'literal',
		});
		if (plan.kind === 'blocked' || plan.kind === 'clear') return plan;
		return { ...plan, agent, commandAgent, isSelected, selection, startup };
	}

	#blockedSubmission(chatId: string, reason: SubmissionBlockReason): ConversationSubmissionOutcome {
		switch (reason) {
			case 'unavailable-start': return rejectUnavailableDraftStart(this.deps, chatId);
			case 'missing-startup': return rejectMissingDraftStartup(this.deps, chatId);
			case 'unsupported-clear':
			case 'clear-attachments':
				this.deps.chatState.appendLocalNoticeForChat(chatId, 'error',
					reason === 'unsupported-clear' ? m.chat_clear_unsupported() : m.chat_clear_no_attachments());
				return 'rejected';
			default: return 'no-op';
		}
	}

	#captureDelivery(
		chat: ChatSessionRecord,
		entry: Omit<ReadyEntry, 'commandAgent'>,
		transcript: SubmissionContext['transcript'],
		draft: ChatDraftSnapshot,
		ownsComposer: boolean,
	): CapturedDelivery {
		const { agent, isSelected, selection, startup } = entry;
		const literal = agent?.executionPolicy === 'literal';
		const isDraft = chat.status === 'draft';
		const handoff = !isDraft && isSelected ? this.pendingAgentHandoff(chat.id) : null;
		return {
			handoff,
			context: {
				transcript,
				chatId: chat.id,
				chat,
				startup,
				contentMode: literal ? 'literal' : undefined,
				contentFormat: literal ? literalInputFormat(agent.inputFormatByModel, selection.model ?? '') : undefined,
				model: literal && !handoff ? (selection.model ?? undefined) : undefined,
				expectedAgentId: (isDraft ? selection.agentId : chat.agentId) ?? undefined,
				expectedAgentOwnershipEpoch: chat.agentOwnershipEpoch ?? undefined,
				draft: ownsComposer && !literal ? draft : { ...draft, preambles: undefined },
				ownsComposer,
				text: entry.text,
				content: entry.text,
				images: [],
				composerRevisionAfterClear: null,
			},
		};
	}

	#dispatchCommand(context: SubmissionContext, entry: ReadyEntry, files: File[]) {
		const { chatId, chat, transcript, ownsComposer, text } = context;
		const { commandAgent, selection } = entry;
		return this.#slashCommands.dispatchSubmission({
			chatId, chat, transcriptViewId: transcript.transcriptViewId || undefined,
			text, images: [...files], ownsComposer,
			executionPolicy: commandAgent?.executionPolicy,
			expectedSelection: commandAgent?.executionPolicy === 'literal'
				? {
						agentId: commandAgent.id,
						agentOwnershipEpoch: chat.agentOwnershipEpoch,
						model: (this.#agentTarget.showsActiveAgentSettings(chatId) ? selection : chat).model ?? null,
					}
				: undefined,
		});
	}

	async #deliverSubmission(
		{ context, handoff }: CapturedDelivery,
		plan: DeliveryPlan,
		files: File[],
		isSelected: boolean,
	): Promise<ConversationSubmissionOutcome> {
		const { deps } = this;
		const { chatId, chat } = context;
		const isDraft = plan.kind === 'draft';
		const destination = isDraft ? null : this.#agentTarget.captureQueueDestination(chat, isSelected);
		let admission = plan.activeTurn ? null : this.#claimDirectAdmission(chatId);
		if (!plan.activeTurn && !admission) return 'no-op';
		let carried: CarriedAgentHandoff | null = null;
		try {
			if (!context.ownsComposer) deps.sessions.patchDraftStartup(chatId, { firstMessage: '', initialImages: [] });
			context.composerRevisionAfterClear = clearOwnedComposer(deps, context);
			carried = handoff ? this.#agentTarget.carry(chatId) : null;
			const settings = waitForSubmission(
				{ settings: deps.sessions.settingsMutations.pendingFor(chatId) }, {}, failure => !failure,
			);
			if (settings && !(await settings)) return this.#restoreSubmission(context);
			const refresh = this.#queue.pendingControlRefresh(chatId);
			if (!isDraft && !plan.activeTurn && refresh) await this.#queue.settleControlRefresh(refresh);
			const route = this.#deliveryRoute(chatId, plan, destination?.pinned ?? false);
			if (route.kind === 'queue' && admission) {
				this.#releaseDirectAdmission(chatId, admission);
				admission = null;
			}
			if (files.length && !(await this.#prepareAttachments(context, files))) return 'rejected';
			if (handoff && this.#handoffChanged(chatId, handoff, carried)) return this.#restoreSubmission(context);
			return await this.#submitPrepared(route, {
				...context,
				text: plan.text,
				content: plan.text,
				expectedQueueDestination: destination?.destination,
				queueOnBusy: !settings && !carried && !plan.text.trimStart().startsWith('/') &&
					(context.model === undefined || context.model === chat.model),
				...(carried ? { handoff: carried.request } : {}),
			}, carried);
		} finally {
			carried?.release();
			if (admission) this.#releaseDirectAdmission(chatId, admission);
		}
	}

	#deliveryRoute(chatId: string, plan: DeliveryPlan, pinned: boolean) {
		return classifySubmission({
			draft: plan.kind === 'draft' ? plan.startup : undefined,
			isProcessing: plan.activeTurn,
			pinned,
			control: pinned ? null : this.deps.conversationUi.getExecutionControl(chatId),
		});
	}

	#handoffChanged(chatId: string, handoff: PendingAgentHandoff, carried: CarriedAgentHandoff | null) {
		const { sessions } = this.deps;
		return failedSubmissionCheck({
			handoff: () => this.pendingAgentHandoff(chatId) === handoff,
			selection: () => sessions.selectedChatId === chatId,
			ownership: () => sessions.byId[chatId]?.agentOwnershipEpoch === carried?.request.expectedAgentOwnershipEpoch,
		});
	}

	async #submitPrepared(
		route: AcceptedInputRoute,
		context: SubmissionContext,
		carried: CarriedAgentHandoff | null,
	): Promise<ConversationSubmissionOutcome> {
		switch (route.kind) {
			case 'draft':
				return submitDraftRoute(this.deps, this.#acceptedInputs, { ...context, startup: route.startup });
			case 'queue': {
				const outcome = await submitQueueRoute(
					this.deps, this.#acceptedInputs, this.#queue, context, carried?.trackQueueReceipt,
				);
				return carried?.settle(outcome) ?? outcome;
			}
			case 'run':
				return this.#runSubmission(context, carried);
		}
	}

	#restoreSubmission(context: SubmissionContext): 'rejected' {
		restoreSubmissionComposer(this.deps, context, context.composerRevisionAfterClear);
		return 'rejected';
	}

	async #prepareAttachments(context: SubmissionContext, files: File[]): Promise<boolean> {
		try {
			context.images = await prepareChatImages(files);
			return true;
		} catch (error) {
			console.error('[SessionController] Failed to prepare attachment payload:', error);
			this.#restoreSubmission(context);
			this.deps.chatState.appendLocalNoticeForChat(
				context.chatId, 'error', m.chat_notice_failed_prepare_attachments({ detail: errorDetail(error) }),
			);
			return false;
		}
	}

	async #runSubmission(context: SubmissionContext, carried: CarriedAgentHandoff | null) {
		this.#reconcileExecutionSelection(context.chatId);
		const ran = await submitRunRoute(this.deps, this.#acceptedInputs, this.#queue, context);
		const outcome = carried?.settle(ran) ?? ran;
		await this.deps.requestProcessingSnapshot('admission').catch(() => undefined);
		return outcome;
	}

	async submitComposerWithSteerPreference(chatId: string): Promise<ConversationSubmissionOutcome> {
		const { deps } = this;
		this.#reconcileExecutionSelection(chatId);
		if (deps.sessions.selectedChatId !== chatId) return 'no-op';
		const selected = deps.sessions.byId[chatId];
		if (!selected?.projectPath) return 'no-op';
		const activeTurn = selected.status === 'running' && selected.isProcessing;
		if (!activeTurn) return this.submitForChat(chatId);
		const changesOwner = this.#agentTarget.nextMessageChangesOwner(chatId);
		if (changesOwner) return this.submitForChat(chatId);
		const draft = deps.composerState.draftSnapshot(chatId);
		const input = draft.text;
		const ownerCatalog = deps.modelCatalogForExecutor(selected.executorId ?? 'local');
		const ownerPolicy = ownerCatalog.getAgent(selected.agentId)?.executionPolicy;
		const commandTarget = chatCommandTarget(
			ownerPolicy === 'conversation' ? input.trim() : input,
			ownerPolicy,
			ownerCatalog.supportsFork(selected.agentId),
		);
		if (commandTarget !== null) return this.submitForChat(chatId);
		const selection = resolveSubmissionSelection(selected, deps.agentState, commandTarget);
		const { readiness, agent } = this.#submissionReadiness(selected, selection, {
			caller: 'composer',
			text: input,
			attachmentCount: draft.attachments.length,
			commandTarget,
		});
		if (readiness.kind === 'blocked' || !agent) return 'no-op';
		const text = agent.executionPolicy === 'literal' ? input : input.trim();
		if (!text) return this.submitForChat(chatId);
		const supportsSteering = ownerCatalog.supportsSteering(selected.agentId);
		const { context } = this.#captureDelivery(
			{ ...selected },
			{ text, agent, isSelected: true, selection, startup: deps.sessions.startupByChatId[chatId] },
			deps.chatState.captureSubmissionTranscript(chatId), draft, true,
		);
		const policyPreflight = this.#scriptPolicyPreflight(
			chatId,
			draft.revision,
			selected.agentOwnershipEpoch,
		);
		if (policyPreflight) {
			const outcome = await policyPreflight;
			if (outcome !== 'ready') return outcome;
		}
		const rejection = steerSubmissionRejection({
			prompt: text,
			supportsSteering,
			attachmentCount: draft.attachments.length,
		});
		if (rejection) {
			deps.chatState.appendLocalNoticeForChat(chatId, 'error', steerShortcutRejectionNotice(rejection));
			return 'rejected';
		}
		return submitSteerRoute(deps, this.#acceptedInputs, context);
	}

	get handoffForkConfirmation(): HandoffForkConfirmationState {
		return this.#handoffForkConfirmation;
	}

	forkChat(
		sourceChatId: string,
		upToOrdinal?: number,
		transcript?: SessionTranscriptLoadTarget & ConversationForkSource['transcript'],
	): Promise<void> {
		const source = transcript
			? ({
					transcript,
					refetchTranscript: () =>
						loadChatTranscript(this.deps, sourceChatId, { restoreBottom: false }, transcript),
				} satisfies ConversationForkSource)
			: undefined;
		return this.#slashCommands.forkChat(sourceChatId, upToOrdinal, source);
	}

	handleAbort(): Promise<void> {
		const chatId = this.deps.sessions.selectedChatId || this.deps.lifecycle.currentChatId;
		return chatId ? this.handleAbortForChat(chatId) : Promise.resolve();
	}

	handleAbortForChat(chatId: string): Promise<void> {
		return requestTurnStop(this.deps, chatId);
	}

	handleInterruptAndSendForChat(chatId: string): Promise<void> {
		return requestInterruptAndSend(this.deps, chatId);
	}

	handlePermissionDecisionForChat(
		chatId: string,
		permissionOccurrenceId: string,
		decision: PermissionDecisionPayload,
	): void {
		this.#permissions.handlePermissionDecision(chatId, permissionOccurrenceId, decision);
	}

	handleExitPlanModeForChat(
		chatId: string,
		permissionOccurrenceId: string,
		choice: string,
		plan: string,
	): void {
		this.#permissions.handleExitPlanMode(chatId, permissionOccurrenceId, choice, plan);
	}

	handleQueueControlErrorForChat(
		chatId: string,
		action: 'pause' | 'resume' | 'move',
		error: unknown,
	): void {
		this.#queue.handleControlErrorForChat(chatId, action, error);
	}

	async pauseQueueForChat(chatId: string): Promise<void> {
		await this.#queue.pauseForChat(chatId);
	}

	async resumeQueueForChat(chatId: string, pauseId: string): Promise<void> {
		await this.#queue.resumeForChat(chatId, pauseId);
	}

	async createQueueEntryForChat(
		chatId: string,
		content: string,
		owner: QueueEntryOwner | null,
	): Promise<void> {
		await this.#queue.createForChat(chatId, content, owner);
	}

	async replaceQueueEntryForChat(
		chatId: string,
		entryId: string,
		content: string,
		expectedRevision: number,
	): Promise<void> {
		await this.#queue.replaceForChat(chatId, entryId, content, expectedRevision);
	}

	async deleteQueueEntryFromPanelForChat(chatId: string, entryId: string): Promise<void> {
		await this.#queue.deleteFromPanelForChat(chatId, entryId);
	}

	async moveQueueEntryForChat(
		chatId: string,
		source: QueueEntry,
		target: QueueEntry,
		placement: QueueEntryPlacement,
		reorderRevision: number,
	): Promise<void> {
		await this.#queue.moveForChat(chatId, source, target, placement, reorderRevision);
	}

	async handleSteerQueuedInputForChat(
		chatId: string,
		entry: QueueEntry,
		reorderRevision: number,
	): Promise<void> {
		await this.#queue.steerEntryForChat(chatId, entry, reorderRevision);
	}

	handleModelSelectionChange(next: AgentSwitchSelection): void {
		if (this.isDirectAdmissionPending(this.deps.sessions.selectedChatId)) return;
		this.#reconcileExecutionSelection(this.deps.sessions.selectedChatId);
		this.#settings.handleModelSelectionChange(next);
	}

	handlePermissionModeChange(mode: PermissionMode): void {
		if (this.isDirectAdmissionPending(this.deps.sessions.selectedChatId)) return;
		this.#settings.handlePermissionModeChange(mode);
	}

	handleThinkingModeChange(mode: ThinkingMode): void {
		if (this.isDirectAdmissionPending(this.deps.sessions.selectedChatId)) return;
		this.#settings.handleThinkingModeChange(mode);
	}

	handleAgentSettingChange(descriptor: AgentSettingDescriptor, value: JsonValue): void {
		if (this.isDirectAdmissionPending(this.deps.sessions.selectedChatId)) return;
		this.#settings.handleAgentSettingChange(descriptor, value);
	}
}
