import { freshSession, handoffChat } from '$lib/api/chats.js';
import { literalInputFormat } from '$shared/input-format';
import type { ChatImage } from '$shared/chat-types';
import { createClientCommandId } from '$lib/chat/conversation/client-command-id.js';
import type { PermissionMode, ThinkingMode } from '$lib/types/chat';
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
import { classifySubmission } from '$lib/chat/conversation/submission-classifier.js';
import {
	ConversationAgentTarget,
	type DisplayedExecutionSelection,
} from './conversation-agent-target.js';
import type { PendingAgentHandoff } from './pending-agent-handoff-store.svelte.js';
import {
	errorDetail,
	prepareChatImages,
} from '$lib/chat/conversation/conversation-submission-helpers.js';
import {
	rejectMissingDraftStartup,
	rejectUnavailableDraftStart,
	restoreAutomaticStartDraft,
	submitDraftRoute,
	submitQueueRoute,
	submitRunRoute,
	submitSteerPreferenceRoute,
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
import {
	chatCommandTarget,
	isClearCommand,
} from '$lib/chat/composer/slash-commands.js';
import type {
	SessionControllerDeps,
	SessionTranscriptLoadTarget,
	PanelTranscriptSnapshotLoader,
} from './conversation-session-controller-types.js';
export type { SessionControllerDeps } from './conversation-session-controller-types.js';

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
			if (!deps.canSubmitToExecutor(executorId)) return false;
			const catalog = deps.modelCatalogForExecutor(executorId);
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
		this.#slashCommands = new ConversationSlashCommandService(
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
				confirmHandoffFork: () => this.#handoffForkConfirmation.ask(),
			},
			this.#acceptedInputs,
		);
		this.#agentSwitch = new ConversationAgentSwitchService({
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
	): Promise<void> {
		try {
			await loadChatTranscript(
				this.deps,
				chatId,
				{ restoreBottom: false },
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

	#restorePreflightSubmission(
		chatId: string,
		text: string,
		images: File[],
		composerRevisionAfterClear: number | null,
	): void {
		if (composerRevisionAfterClear === null) return;
		this.deps.composerState.restoreDraftIfRevision(
			chatId,
			composerRevisionAfterClear,
			text,
			images,
		);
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
			transformPending: false,
			unsupportedAttachments: false,
			directAdmissionPending: this.isDirectAdmissionPending(chat.id),
			restoringQueuedSettings: input.commandTarget !== 'controller' && this.restoringQueuedSettings(chat.id),
			inheritsQueuedOwner: input.commandTarget === null &&
				this.deps.sessions.selectedChatId === chat.id && this.inheritsQueuedOwner(chat.id),
			agentAvailable: Boolean(agent),
			executorReady: this.deps.canSubmitToExecutor(executorId),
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
		const ownsComposer = !automatic;
		const caller = automatic ? 'automatic-start' : 'composer';
		const original = deps.sessions.byId[chatId];
		if (!original?.projectPath) return 'no-op';
		const selected = { ...original };
		const transcript = deps.chatState.captureSubmissionTranscript(chatId);
		const draft = deps.composerState.draftSnapshot(chatId);
		const submissionImages = [...(automatic?.images ?? draft.attachments)];
		this.#reconcileExecutionSelection(chatId);
		const current = deps.sessions.byId[chatId];
		if (!current?.projectPath) return 'no-op';
		const isDraft = selected.status === 'draft';
		let text = automatic?.text ?? draft.text;
		const chatCatalog = deps.modelCatalogForExecutor(selected.executorId ?? 'local');
		const owner = isDraft ? null : chatCatalog.getAgent(selected.agentId);
		if (!automatic && isClearCommand(text)) {
			if (isDraft || this.isDirectAdmissionPending(chatId)) return 'no-op';
			if (owner?.executionPolicy !== 'literal') {
				deps.chatState.appendLocalNoticeForChat(chatId, 'error', m.chat_clear_unsupported());
				return 'rejected';
			}
			if (submissionImages.length > 0) {
				deps.chatState.appendLocalNoticeForChat(chatId, 'error', m.chat_clear_no_attachments());
				return 'rejected';
			}
			this.clearHistory.request(chatId, ownsComposer);
			return 'no-op';
		}
		const draftStartup = deps.sessions.startupByChatId[chatId];
		const startup = draftStartup && { ...draftStartup };
		if (
			automatic &&
			(!isDraft || !startup || (!startup.firstMessage?.trim() && !startup.initialImages?.length))
		)
			return 'no-op';
		const commandTarget = isDraft
			? null
			: chatCommandTarget(text, owner?.executionPolicy, chatCatalog.supportsFork(selected.agentId));

		const isSelected = deps.sessions.selectedChatId === chatId;
		const selection = resolveSubmissionSelection(
			selected, isSelected ? deps.agentState : null, commandTarget, startup,
		);
		const { readiness, agent } = this.#submissionReadiness(selected, selection, {
			caller,
			text,
			attachmentCount: submissionImages.length,
			commandTarget,
		});
		if (readiness.kind === 'blocked') {
			if (caller === 'automatic-start' && readiness.reason !== 'admission-pending' && readiness.reason !== 'empty')
				return rejectUnavailableDraftStart(deps, chatId);
			return 'no-op';
		}
		const previousText = draft.text;
		const previousImages = [...draft.attachments];
		const literal = agent?.executionPolicy === 'literal';
		const handoff = !isDraft && isSelected ? this.pendingAgentHandoff(chatId) : null;
		const submission = {
			transcript,
			chatId,
			chat: selected,
			startup,
			contentMode: literal ? ('literal' as const) : undefined,
			contentFormat: literal
				? literalInputFormat(agent.inputFormatByModel, selection.model ?? '')
				: undefined,
			model: literal && !handoff ? (selection.model ?? undefined) : undefined,
			expectedAgentId: (isDraft ? selection.agentId : selected.agentId) ?? undefined,
			expectedAgentOwnershipEpoch: selected.agentOwnershipEpoch ?? undefined,
			previousText,
			previousImages,
			ownsComposer,
		};
		const policyPreflight = this.#scriptPolicyPreflight(
			chatId,
			ownsComposer ? draft.revision : undefined,
			selected.agentOwnershipEpoch,
		);
		if (policyPreflight) {
			const outcome = await policyPreflight;
			if (outcome !== 'ready') return outcome;
		}
		const commandAgent = isDraft ? agent : owner;
		const literalCommand = commandAgent?.executionPolicy === 'literal';
		const slash =
			literal && automatic
				? { kind: 'continue' as const, content: text }
				: this.#slashCommands.dispatchSubmission({
						chatId,
						chat: selected,
						transcriptViewId: transcript.transcriptViewId || undefined,
						text: literalCommand ? text : text.trim(),
						images: [...submissionImages],
						ownsComposer,
						executionPolicy: commandAgent?.executionPolicy,
						expectedSelection: literalCommand
							? {
									agentId: commandAgent.id,
									agentOwnershipEpoch: selected.agentOwnershipEpoch,
									model:
										(this.#agentTarget.showsActiveAgentSettings(chatId) ? selection : selected)
											.model ?? null,
								}
							: undefined,
					});
		if (slash.kind === 'handled') return slash.outcome;
		if (slash.kind === 'steer') {
			return submitSteerRoute(deps, this.#acceptedInputs, {
				...submission,
				text: text.trim(),
				content: slash.content,
				images: [],
				composerRevisionAfterClear: null,
			});
		}
		text = literal ? slash.content : slash.content.trim();
		if (isDraft && !startup) return rejectMissingDraftStartup(deps, chatId);

		if (
			handoff &&
			(this.pendingAgentHandoff(chatId) !== handoff ||
				this.#agentTarget.pendingHandoffs.isSubmitting(handoff))
		)
			return 'no-op';
		const captured = isDraft ? null : this.#agentTarget.captureQueueDestination(selected, isSelected);
		const activeTurn = current.status === 'running' && current.isProcessing;
		let directAdmission: symbol | null = null;
		if (!activeTurn) {
			directAdmission = this.#claimDirectAdmission(chatId);
			if (!directAdmission) return 'no-op';
		}
		if (automatic) {
			deps.sessions.patchDraftStartup(chatId, { firstMessage: '', initialImages: [] });
		}

		let composerRevisionAfterClear: number | null = null;
		if (ownsComposer) {
			composerRevisionAfterClear = deps.composerState.clearAfterSubmit(chatId);
		}

		const carried = handoff ? this.#agentTarget.carry(chatId) : null;
		try {
			const pendingSettings = waitForSubmission(
				{ settings: deps.sessions.settingsMutations.pendingFor(chatId) },
				{},
				failure => !failure,
			);
			if (pendingSettings && !(await pendingSettings)) {
				this.#restorePreflightSubmission(
					chatId,
					previousText,
					previousImages,
					composerRevisionAfterClear,
				);
				return 'rejected';
			}
			const pendingControlRefresh = this.#queue.pendingControlRefresh(chatId);
			if (!isDraft && !activeTurn && pendingControlRefresh) {
				await this.#queue.settleControlRefresh(pendingControlRefresh);
			}
			const route = captured?.pinned
				? 'queue'
				: classifySubmission({
						isDraft,
						isProcessing: activeTurn,
						control: deps.conversationUi.getExecutionControl(chatId),
					});
			if (route !== 'direct' && route !== 'draft' && directAdmission) {
				this.#releaseDirectAdmission(chatId, directAdmission);
				directAdmission = null;
			}

			let imagePayload: ChatImage[] = [];
			try {
				if (submissionImages.length > 0) imagePayload = await prepareChatImages(submissionImages);
			} catch (error) {
				console.error('[SessionController] Failed to prepare attachment payload:', error);
				this.#restorePreflightSubmission(
					chatId,
					previousText,
					previousImages,
					composerRevisionAfterClear,
				);
				deps.chatState.appendLocalNoticeForChat(
					chatId,
					'error',
					m.chat_notice_failed_prepare_attachments({
						detail: errorDetail(error),
					}),
				);
				return 'rejected';
			}

			if (handoff && failedSubmissionCheck({
				handoff: () => this.pendingAgentHandoff(chatId) === handoff,
				selection: () => deps.sessions.selectedChatId === chatId,
				ownership: () => deps.sessions.byId[chatId]?.agentOwnershipEpoch === carried?.request.expectedAgentOwnershipEpoch,
			})) {
				this.#restorePreflightSubmission(
					chatId,
					previousText,
					previousImages,
					composerRevisionAfterClear,
				);
				return 'rejected';
			}

			const context = {
				...submission,
				text,
				content: text,
				images: imagePayload,
				composerRevisionAfterClear,
				...(carried ? { handoff: carried.request } : {}),
			};
			if (route === 'queue') {
				const outcome = await submitQueueRoute(
					deps,
					this.#acceptedInputs,
					this.#queue,
					{
						...context,
						expectedQueueDestination: captured?.destination,
					},
					carried?.trackQueueReceipt,
				);
				return carried?.settle(outcome) ?? outcome;
			}
			if (route === 'draft') {
				if (!startup) return 'rejected';
				return await submitDraftRoute(deps, this.#acceptedInputs, { ...context, startup });
			}
			this.#reconcileExecutionSelection(chatId);
			const ran = await submitRunRoute(deps, this.#acceptedInputs, this.#queue, context);
			const outcome = carried?.settle(ran) ?? ran;
			await deps.requestProcessingSnapshot('admission').catch(() => undefined);
			return outcome;
		} finally {
			carried?.release();
			if (directAdmission) this.#releaseDirectAdmission(chatId, directAdmission);
		}
	}

	async submitComposerWithSteerPreference(chatId: string): Promise<ConversationSubmissionOutcome> {
		const { deps } = this;
		this.#reconcileExecutionSelection(chatId);
		if (deps.sessions.selectedChatId !== chatId) return 'no-op';
		const selected = deps.sessions.byId[chatId];
		if (!selected?.projectPath) return 'no-op';
		const draft = deps.composerState.draftSnapshot(chatId);
		const input = draft.text;
		if (selected.status !== 'running' || !selected.isProcessing || this.#agentTarget.nextMessageChangesOwner(chatId))
			return this.submitForChat(chatId);
		const ownerCatalog = deps.modelCatalogForExecutor(selected.executorId ?? 'local');
		const ownerPolicy = ownerCatalog.getAgent(selected.agentId)?.executionPolicy;
		const commandTarget = chatCommandTarget(
			ownerPolicy === 'conversation' ? input.trim() : input,
			ownerPolicy,
			ownerCatalog.supportsFork(selected.agentId),
		);
		if (commandTarget === 'controller') return this.submitForChat(chatId);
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
		const submission = {
			transcript: deps.chatState.captureSubmissionTranscript(chatId),
			chatId,
			chat: { ...selected },
			text,
			previousText: draft.text,
			previousImages: [...draft.attachments],
			contentMode: agent.executionPolicy === 'literal' ? ('literal' as const) : undefined,
			contentFormat: agent.executionPolicy === 'literal'
				? literalInputFormat(agent.inputFormatByModel, selection.model ?? '')
				: undefined,
			supportsSteering: ownerCatalog.supportsSteering(selected.agentId),
		};
		const policyPreflight = this.#scriptPolicyPreflight(
			chatId,
			draft.revision,
			selected.agentOwnershipEpoch,
		);
		if (policyPreflight) {
			const outcome = await policyPreflight;
			if (outcome !== 'ready') return outcome;
		}
		return submitSteerPreferenceRoute(deps, this.#acceptedInputs, submission);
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
