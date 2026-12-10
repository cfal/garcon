// Owns chat lifecycle and delegates all viewport operations through the dependency interface.

import { getChatSnapshot, handoffChat, interruptAndSendChat, stopChat } from '$lib/api/chats.js';
import { literalInputFormat } from '$shared/input-format';
import { isStopSatisfied, type ChatImage } from '$shared/chat-types';
import { createClientCommandId } from '$lib/chat/conversation/client-command-id.js';
import {
	INITIAL_VISIBLE_MESSAGES,
	type ChatLoadMessagesOptions,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type { PermissionMode, ThinkingMode } from '$lib/types/chat';
import type { AgentSettingDescriptor } from '$shared/agent-integration';
import type { JsonValue } from '$shared/json';
import type {
	PermissionDecisionPayload,
	QueueEntryPlacement,
	AgentHandoffRequest,
} from '$shared/chat-command-contracts';
import type { QueueEntry } from '$shared/queue-state';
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
import { HandoffForkConfirmationState } from './handoff-fork-confirmation.svelte.js';
import { ConversationClearController } from './conversation-clear-controller.svelte.js';
import { ExecutorHandoffProjectState } from './executor-handoff-project.svelte.js';
import { ConversationPermissionService } from './conversation-permission-service.js';
import { AcceptedInputSubmissionService } from '$lib/chat/conversation/accepted-input-submission-service.js';
import type { ConversationSubmissionOutcome } from '$lib/chat/conversation/conversation-submission-outcome.js';
import { classifySubmission } from '$lib/chat/conversation/submission-classifier.js';
import { ConversationAgentTarget } from './conversation-agent-target.js';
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
	type ConversationExecutionProjection,
	type ConversationExecutionSelection,
} from './conversation-execution-selection.js';
import { ApiError } from '$lib/api/client.js';
import { CommandOutcomeUnknownError } from './idempotent-command.js';
import { resolveConversationModelSelection } from './conversation-model-selection.js';
import { isCustomProviderSelectionAvailable } from '$lib/agents/provider-selection.js';
import { isClearCommand, isControllerSlashCommand } from '$lib/chat/composer/slash-commands.js';
import type {
	SessionControllerDeps,
	SessionTranscriptLoadTarget,
	PanelTranscriptSnapshotLoader,
} from './conversation-session-controller-types.js';
export type { SessionControllerDeps } from './conversation-session-controller-types.js';

interface DirectAdmissionBarrier {
	settled: Promise<void>;
	release: () => void;
}

function createDirectAdmissionBarrier(): DirectAdmissionBarrier {
	let release!: () => void;
	const settled = new Promise<void>((resolve) => {
		release = resolve;
	});
	return { settled, release };
}

export class ConversationSessionController {
	#lastChatId: string | null = null;
	#pendingDirectAdmissions = $state.raw<ReadonlyMap<string, DirectAdmissionBarrier>>(new Map());
	readonly #slashCommands: ConversationSlashCommandService;
	readonly #agentSwitch: ConversationAgentSwitchService;
	readonly #acceptedInputs: AcceptedInputSubmissionService;
	readonly #queue: ConversationQueueController;
	readonly #settings: ConversationSettingsController;
	readonly #permissions: ConversationPermissionService;
	#observedExecutionProjection: ConversationExecutionProjection | undefined;
	readonly #agentTarget: ConversationAgentTarget;
	readonly #handoffForkConfirmation = new HandoffForkConfirmationState();
	readonly executorHandoff: ExecutorHandoffProjectState;
	readonly clearHistory: ConversationClearController;

	constructor(private deps: SessionControllerDeps) {
		this.clearHistory = new ConversationClearController(deps);
		this.executorHandoff = new ExecutorHandoffProjectState(
			(executorId, selection) => {
				if (!deps.canSubmitToExecutor(executorId)) return false;
				const catalog = deps.modelCatalogForExecutor(executorId);
				const target = this.executorHandoff.target;
				const isDraft = target !== null && deps.sessions.isDraft(target.chatId);
				if (!isDraft && catalog.getAgent(selection.agentId)?.executionPolicy === 'literal') return false;
				return Boolean(catalog.getModelForSelection(selection.agentId, selection.model, selection.modelEndpointId));
			},
		);
		this.#acceptedInputs = new AcceptedInputSubmissionService();
		const agentTarget = new ConversationAgentTarget(deps);
		this.#agentTarget = agentTarget;
		this.#slashCommands = new ConversationSlashCommandService(
			{
				...deps,
				refetchTranscript: (chatId) => this.#loadChat(chatId),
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
			commitHandoff: (chatId, handoff) => this.#commitHandoff(chatId, handoff),
			pendingHandoffs: agentTarget.pendingHandoffs,
			currentPendingHandoff: (chatId) => agentTarget.pending(chatId),
			effectiveOwner: (chatId) => agentTarget.effectiveOwner(chatId),
			// A direct send this client is still admitting makes the chat busy before the server says so.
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
			pendingAgentSelection: {
				patch: (chatId, patch) => agentTarget.patchPending(chatId, patch),
				locksExecutionSettings: (chatId) => agentTarget.executionSettingsLocked(chatId),
			},
		});
	}

	// Returns the pick the next composer submission hands the chat off with.
	pendingAgentHandoff(chatId: string | null): PendingAgentHandoff | null {
		return this.#agentTarget.pending(chatId);
	}

	discardPendingAgentHandoff(chatId: string): void {
		this.#agentTarget.discard(chatId);
	}

	executionSettingsLocked(chatId: string | null): boolean {
		return this.#agentTarget.executionSettingsLocked(chatId);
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

	#applyExecutionSelection(selection: ConversationExecutionSelection): void {
		const { agentState } = this.deps;
		agentState.executorId = selection.executorId ?? 'local';
		agentState.projectPath = selection.projectPath ?? '';
		const modelCatalog = this.deps.modelCatalogForExecutor(agentState.executorId);
		agentState.setAgentId(selection.agentId);
		agentState.setModelSelection({
			model: modelCatalog.selectionValueFor(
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

	async #commitHandoff(chatId: string, handoff: AgentHandoffRequest): Promise<void> {
		const admission = this.#claimDirectAdmission(chatId);
		if (!admission) throw new Error(m.chat_notice_handoff_requires_idle());
		const request = { chatId, handoff, clientRequestId: createClientCommandId() };
		try {
			const pendingSettings = this.deps.sessions.settingsMutations.pendingFor(chatId);
			if (pendingSettings && !(await pendingSettings)) return;
			const response = await handoffChat(request);
			const current = this.deps.sessions.byId[chatId];
			if (current?.agentOwnershipEpoch === handoff.expectedAgentOwnershipEpoch) {
				this.deps.sessions.reconcileAcceptedHandoffProjection(response.chat);
			} else {
				// A newer projection may already include later settings or another handoff.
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
		deps.lifecycle.setCurrentChatId(null);
		deps.conversationUi.activateTransientFeed(null);
		deps.setIsViewportPinnedToBottom(true);
		deps.setInitialBottomRestorePending(null);
	}

	#reconcileExecutionSelection(chatId: string | null): void {
		if (!chatId || chatId !== this.deps.sessions.selectedChatId) return;
		const displayed = this.#agentTarget.displayedSelection(chatId) ?? undefined;
		if (sameExecutionProjection(this.#observedExecutionProjection, displayed)) return;
		this.#observedExecutionProjection = displayed;
		if (displayed) this.#applyExecutionSelection(displayed);
	}

	// Deduplicates chat-switch calls so the component effect can be stateless.
	handleChatSwitchIfChanged(chatId: string | null): void {
		this.#agentTarget.prune();
		if (this.executorHandoff.target && this.executorHandoff.target.chatId !== chatId)
			this.executorHandoff.cancel();
		if (chatId === this.#lastChatId) {
			this.#reconcileExecutionSelection(chatId);
			return;
		}
		this.clearHistory.handleChatSwitch(chatId);
		// Route selection can arrive before the chat-list record. Defers the
		// transition so hydration can retry without poisoning the dedupe key.
		if (chatId && !this.deps.sessions.byId[chatId]) return;
		if (this.#lastChatId) {
			this.deps.composerState.saveDraft(this.#lastChatId);
		}
		this.#lastChatId = chatId;
		this.handleChatSwitch(chatId);
	}

	// Resets per-chat state and loads messages when the selected chat changes.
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

		// Restores cached messages immediately while the server round-trip completes.
		const restored = deps.chatState.activateChat(chatId);
		if (!preservesMountedPresentation && restored) {
			requestAnimationFrame(() => deps.scrollToBottom());
		}

		deps.conversationUi.activateTransientFeed(chatId);
		if (!preservesMountedPresentation) deps.setIsViewportPinnedToBottom(true);

		this.#observedExecutionProjection = undefined;
		this.#reconcileExecutionSelection(chatId);

		if (selected.status === 'draft') {
			deps.lifecycle.setCurrentChatId(null);
			deps.composerState.restoreDraft(chatId);
			const startup = deps.sessions.startupByChatId[chatId];
			if (startup) {
				deps.agentState.executorId = startup.executorId ?? 'local';
				deps.agentState.projectPath = selected.projectPath;
				deps.agentState.setAgentId(
					startup.agentId as Parameters<typeof deps.agentState.setAgentId>[0],
				);
				const modelValue = deps.modelCatalog.selectionValueFor(
					startup.agentId,
					startup.model,
					startup.modelEndpointId,
				);
				deps.agentState.setModelSelection({
					model: modelValue,
					apiProviderId: startup.apiProviderId ?? null,
					modelEndpointId: startup.modelEndpointId ?? null,
					modelProtocol: startup.modelProtocol ?? null,
				});
				deps.agentState.permissionMode = startup.permissionMode;
				deps.agentState.thinkingMode = startup.thinkingMode;
				deps.agentState.setAgentSettings(startup.agentSettings);
				if (startup.firstMessage?.trim() || (startup.initialImages?.length ?? 0) > 0) {
					const startupText = startup.firstMessage;
					const startupImages = startup.initialImages ?? [];
					const startupChatId = chatId;
					queueMicrotask(() => {
						if (!deps.sessions.byId[startupChatId]) return;
						void this.#submitForChat('automatic-start', startupChatId, startupText, startupImages);
					});
				}
			}
			return;
		}

		deps.lifecycle.setCurrentChatId(chatId);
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

	async loadChat(
		chatId: string,
		options: { minimumMessageLimit?: number; restoreBottom?: boolean } = {},
	): Promise<void> {
		try {
			await this.#loadChat(chatId, options);
		} catch {
			// Leaves restored messages visible until reconnect or a manual retry.
		}
	}

	async loadPanelChat(
		chatId: string,
		transcript: SessionTranscriptLoadTarget,
		loadPanelSnapshot: PanelTranscriptSnapshotLoader,
	): Promise<void> {
		try {
			await this.#loadChat(chatId, { restoreBottom: false }, transcript, loadPanelSnapshot);
		} catch {
			// Leaves the panel's load error visible for another explicit retry.
		}
	}

	async #loadChat(
		chatId: string,
		options: { minimumMessageLimit?: number; restoreBottom?: boolean } = {},
		transcript: SessionTranscriptLoadTarget = this.deps.chatState,
		loadPanelSnapshot?: PanelTranscriptSnapshotLoader,
	): Promise<void> {
		const { deps } = this;
		let minimumMessageLimit =
			options.minimumMessageLimit ??
			Math.min(transcript.chatMessages.length, INITIAL_VISIBLE_MESSAGES);

		// Restore from cache if no messages are loaded yet (e.g., WS reconnect path).
		// The primary restore happens earlier in handleChatSwitch.
		if (transcript.chatMessages.length === 0) {
			const restored = transcript.activateChat(chatId);
			minimumMessageLimit = Math.max(minimumMessageLimit, restored?.count ?? 0);
		}

		if (options.restoreBottom !== false && transcript.chatMessages.length > 0) {
			this.#requestBottomRestore(chatId);
		}

		const executionResponse = deps.conversationUi.captureExecutionResponse();
		const initialSnapshotPromise = getChatSnapshot(chatId, 1).catch(() => null);
		const loadOptions: ChatLoadMessagesOptions = {
			minimumLimit: minimumMessageLimit,
			purpose: 'activation',
		};
		if (loadPanelSnapshot) {
			const loaded = await loadPanelSnapshot(loadOptions);
			if (!loaded) return;
		} else {
			await transcript.loadMessages(chatId, loadOptions);
		}
		if (deps.sessions.selectedChatId !== chatId) return;

		if (options.restoreBottom !== false) this.#requestBottomRestore(chatId);

		const record = deps.sessions.byId[chatId];
		if (
			record?.lastActivityAt &&
			(!record.lastReadAt || record.lastReadAt < record.lastActivityAt)
		) {
			deps.readReceiptOutbox.enqueue(chatId, record.lastActivityAt);
			deps.sessions.patchLastReadAt(chatId, record.lastActivityAt);
		}

		const initialSnapshot = await initialSnapshotPromise;
		const loadedCursor = transcript.transcriptCache.readAppliedCursor(chatId);
		if (
			deps.sessions.selectedChatId === chatId &&
			initialSnapshot?.chat.id === chatId &&
			initialSnapshot.transcript.availability === 'available' &&
			!loadedCursor?.stale &&
			initialSnapshot.transcript.transcriptViewId === loadedCursor?.transcriptViewId
		) {
			executionResponse.setTransientFeedFromSnapshot(initialSnapshot.transientFeed);
		}
	}

	#requestBottomRestore(chatId: string): void {
		requestAnimationFrame(() => {
			if (this.deps.sessions.selectedChatId !== chatId || this.deps.chatState.isUserScrolledUp) {
				return;
			}
			this.deps.scrollToBottom();
		});
	}

	isDirectAdmissionPending(chatId: string | null): boolean {
		return chatId !== null && this.#pendingDirectAdmissions.has(chatId);
	}

	#claimDirectAdmission(chatId: string): DirectAdmissionBarrier | null {
		if (this.#pendingDirectAdmissions.has(chatId)) return null;
		const barrier = createDirectAdmissionBarrier();
		const next = new Map(this.#pendingDirectAdmissions);
		next.set(chatId, barrier);
		this.#pendingDirectAdmissions = next;
		return barrier;
	}

	#releaseDirectAdmission(chatId: string, barrier: DirectAdmissionBarrier): void {
		if (this.#pendingDirectAdmissions.get(chatId) !== barrier) return;
		const next = new Map(this.#pendingDirectAdmissions);
		next.delete(chatId);
		this.#pendingDirectAdmissions = next;
		barrier.release();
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

	// Accepts an explicit chat ID so draft startup cannot race selection changes.
	submitForChat(
		chatId: string,
		messageOverride?: string,
		imageOverride?: File[],
	): Promise<ConversationSubmissionOutcome> {
		return this.#submitForChat('explicit', chatId, messageOverride, imageOverride);
	}

	async #submitForChat(
		source: 'explicit' | 'automatic-start',
		chatId: string,
		messageOverride?: string,
		imageOverride?: File[],
	): Promise<ConversationSubmissionOutcome> {
		const outcome = await this.#submitInputForChat(source, chatId, messageOverride, imageOverride);
		if (
			source === 'automatic-start' &&
			outcome === 'rejected' &&
			this.deps.sessions.byId[chatId]?.status === 'draft'
		) {
			restoreAutomaticStartDraft(this.deps, chatId, messageOverride ?? '', imageOverride ?? []);
		}
		return outcome;
	}

	async #submitInputForChat(
		source: 'explicit' | 'automatic-start',
		chatId: string,
		messageOverride?: string,
		imageOverride?: File[],
	): Promise<ConversationSubmissionOutcome> {
		const { deps } = this;
		const ownsComposer = messageOverride === undefined && imageOverride === undefined;
		while (this.isDirectAdmissionPending(chatId)) {
			if (
				ownsComposer ||
				source === 'automatic-start' ||
				deps.sessions.byId[chatId]?.status === 'draft'
			)
				return 'no-op';
			await this.#pendingDirectAdmissions.get(chatId)?.settled;
		}
		this.#reconcileExecutionSelection(chatId);
		const selected = deps.sessions.byId[chatId];
		if (!selected?.projectPath) return 'no-op';
		const isDraft = selected.status === 'draft';
		const draft = deps.composerState.draftSnapshot(chatId);
		let text = messageOverride ?? draft.text;
		const submissionImages = imageOverride ?? draft.attachments;
		if (source === 'explicit' && isClearCommand(text)) {
			if (isDraft) return 'no-op';
			const owner = deps.modelCatalogForExecutor(selected.executorId ?? 'local').getAgent(selected.agentId ?? '');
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
		const startup = deps.sessions.startupByChatId[chatId];
		if (
			source === 'automatic-start' &&
			(!isDraft || !startup || (!startup.firstMessage?.trim() && !startup.initialImages?.length))
		)
			return 'no-op';
		let selection: Parameters<typeof isCustomProviderSelectionAvailable>[1] & {
			executorId?: string | null;
		} = selected;
		if (selected.status === 'draft' && startup) {
			selection = startup;
		} else if (deps.sessions.selectedChatId === chatId) {
			selection = deps.agentState;
		}
		const executorId = selection.executorId ?? 'local';
		const agent = deps.modelCatalogForExecutor(executorId).getAgent(selection.agentId ?? '');
		// Evaluated only when an owner check would block, so other routes never consult the queue.
		const inheritsQueuedOwner = () =>
			deps.sessions.selectedChatId === chatId && this.inheritsQueuedOwner(chatId);
		if (!agent && !inheritsQueuedOwner())
			return isDraft && source === 'automatic-start' ? rejectUnavailableDraftStart(deps, chatId) : 'no-op';
		// Handoff targets are never literal, so an owner whose catalog is offline converses.
		const executionPolicy = agent?.executionPolicy ?? 'conversation';
		const literal = executionPolicy === 'literal';
		const contentMode = literal ? 'literal' as const : undefined;
		const contentFormat = literal && agent ? literalInputFormat(agent.inputFormatByModel, selection.model ?? '') : undefined;
		// The composer selection already shows this pick, so the checks above validated its target.
		const handoff =
			!isDraft && deps.sessions.selectedChatId === chatId ? this.pendingAgentHandoff(chatId) : null;
		const capturedSelection = {
			model: literal && !handoff ? selection.model ?? undefined : undefined,
			// The server checks expectations against the durable owner, which the composer
			// selection no longer mirrors while a switch is pending or queued.
			expectedAgentId: (isDraft ? selection.agentId : selected.agentId) ?? undefined,
			expectedAgentOwnershipEpoch: selected.agentOwnershipEpoch ?? undefined,
		};
		if (!literal) text = text.trim();
		if (
			(isDraft || !isControllerSlashCommand(text, executionPolicy)) &&
			(!deps.canSubmitToExecutor(executorId) ||
				!isCustomProviderSelectionAvailable(deps.modelCatalogForExecutor(executorId), selection)) &&
			!inheritsQueuedOwner()
		) {
			return selected.status === 'draft' && source === 'automatic-start'
				? rejectUnavailableDraftStart(deps, chatId)
				: 'no-op';
		}
		if (!text.trim() && submissionImages.length === 0) return 'no-op';
		const previousText = draft.text;
		const previousImages = [...draft.attachments];
		const slash = literal && source === 'automatic-start'
			? { kind: 'continue' as const, content: text }
			: this.#slashCommands.dispatchSubmission({
			chatId,
			chat: selected,
			text,
			images: [...submissionImages],
			ownsComposer,
			executionPolicy,
			expectedSelection: literal && agent ? {
				agentId: agent.id,
				agentOwnershipEpoch: selected.agentOwnershipEpoch,
				model: selection.model ?? null,
			} : undefined,
		});
		if (slash.kind === 'handled') return slash.outcome;

		const specializedContext = {
			...capturedSelection,
			contentMode,
			contentFormat,
			chatId,
			chat: selected,
			startup,
			text,
			content: slash.content,
			images: [] as ChatImage[],
			previousText,
			previousImages,
			ownsComposer,
			composerRevisionAfterClear: null,
		};
		if (slash.kind === 'steer') {
			return submitSteerRoute(deps, this.#acceptedInputs, specializedContext);
		}
		if (isDraft && !startup) return rejectMissingDraftStartup(deps, chatId);

		const captured = isDraft ? null : this.#agentTarget.captureQueueDestination(
			selected, deps.sessions.selectedChatId === chatId,
		);
		const activeTurn = selected.status === 'running' && selected.isProcessing;
		let directAdmission: DirectAdmissionBarrier | null = null;
		if (!activeTurn) {
			directAdmission = this.#claimDirectAdmission(chatId);
			if (!directAdmission) return 'no-op';
		}
		if (source === 'automatic-start') {
			// Consumes the one-shot trigger even when delivery later becomes uncertain.
			deps.sessions.patchDraftStartup(chatId, { firstMessage: '', initialImages: [] });
		}

		let composerRevisionAfterClear: number | null = null;
		if (ownsComposer) {
			composerRevisionAfterClear = deps.composerState.clearAfterSubmit(chatId);
		}

		// Freezes the pick from here, so edits during preflight or delivery cannot miss the request.
		const carried = handoff ? this.#agentTarget.carry(chatId) : null;
		try {
			const pendingSettings = deps.sessions.settingsMutations.pendingFor(chatId);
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
			const route = captured?.pinned ? 'queue' : classifySubmission({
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

			const context = {
				...capturedSelection,
				contentMode,
				contentFormat,
				chatId,
				chat: selected,
				startup,
				text,
				content: slash.content,
				images: imagePayload,
				previousText,
				previousImages,
				ownsComposer,
				composerRevisionAfterClear,
				...(carried ? { handoff: carried.request } : {}),
			};
			if (route === 'queue') {
				const outcome = await submitQueueRoute(deps, this.#acceptedInputs, this.#queue, {
					...context,
					expectedQueueDestination: captured?.destination,
				}, carried?.trackQueueReceipt);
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
		if (deps.sessions.selectedChatId !== chatId || this.isDirectAdmissionPending(chatId)) {
			return 'no-op';
		}
		if (isClearCommand(deps.composerState.inputText)) return this.submitForChat(chatId);
		// Steering would reach the current owner although the message is meant for the owner a
		// pending pick or queued switch moves to, so it queues instead.
		if (this.#agentTarget.nextMessageChangesOwner(chatId)) return this.submitForChat(chatId);
		const agent = deps.modelCatalogForExecutor(deps.agentState.executorId).getAgent(deps.agentState.agentId);
		if (!agent) return 'no-op';
		const selected = deps.sessions.byId[chatId];
		if (!selected?.projectPath) return 'no-op';
		const text = agent.executionPolicy === 'literal' ? deps.composerState.inputText : deps.composerState.inputText.trim();
		const hasAttachments = deps.composerState.images.length > 0;
		if (!text.trim() && !hasAttachments) return 'no-op';
		if (selected.status === 'running' && isControllerSlashCommand(text, agent.executionPolicy))
			return this.submitForChat(chatId);
		if (
			!deps.canSubmitToExecutor(deps.agentState.executorId) ||
			!isCustomProviderSelectionAvailable(
				deps.modelCatalogForExecutor(deps.agentState.executorId),
				deps.agentState,
			)
		) {
			return 'no-op';
		}
		if (selected.status !== 'running' || !selected.isProcessing || !text) {
			return this.submitForChat(chatId);
		}
		return submitSteerPreferenceRoute(deps, this.#acceptedInputs, {
			chatId,
			chat: selected,
			text,
			contentMode: agent.executionPolicy === 'literal' ? 'literal' : undefined,
			contentFormat: agent.executionPolicy === 'literal'
				? literalInputFormat(agent.inputFormatByModel, deps.agentState.model) : undefined,
			supportsSteering: deps
				.modelCatalogForExecutor(selected.executorId ?? 'local')
				.supportsSteering(selected.agentId),
		});
	}

	// Forks a chat without sending a new message, then selects the fork. Backs
	// both the in-chat Fork button and the bare `/fork` command. For agents that
	// support it the server snapshots the transcript up to the last completed
	// turn, so this works while the source chat is still processing.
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
						this.#loadChat(sourceChatId, { restoreBottom: false }, transcript),
				} satisfies ConversationForkSource)
			: undefined;
		return this.#slashCommands.forkChat(sourceChatId, upToOrdinal, source);
	}

	handleAbort(): Promise<void> {
		const chatId = this.deps.sessions.selectedChatId || this.deps.lifecycle.currentChatId;
		return chatId ? this.handleAbortForChat(chatId) : Promise.resolve();
	}

	handleAbortForChat(chatId: string): Promise<void> {
		return this.#requestTurnStop(chatId, stopChat);
	}

	handleInterruptAndSendForChat(chatId: string): Promise<void> {
		return this.#requestTurnStop(chatId, interruptAndSendChat);
	}

	#requestTurnStop(
		chatId: string,
		request: typeof stopChat | typeof interruptAndSendChat,
	): Promise<void> {
		const { deps } = this;
		const response = deps.conversationUi.captureExecutionResponse();
		const chat = deps.sessions.byId[chatId];
		if (!chat) return Promise.resolve();
		const lifecycle = deps.lifecycleForChat(chatId);
		if (lifecycle.loadingStatus?.can_interrupt === false) return Promise.resolve();
		const clientRequestId = createClientCommandId();
		const previous = lifecycle.beginStopping(chatId, clientRequestId);
		const restore = () => lifecycle.restoreStopping(chatId, clientRequestId, previous);
		const appendFailure = (detail: string) => {
			if (!deps.sessions.byId[chatId]) return;
			deps.chatState.appendLocalNoticeForChat(
				chatId,
				'error',
				m.chat_notice_failed_stop_chat({ detail }),
			);
		};
		return request({
			clientRequestId,
			chatId,
			agentId: chat.agentId,
		})
			.then(async (result) => {
				if (deps.sessions.byId[chatId]) {
					response.setExecutionControlFromLiveUpdate(chatId, result.control);
				}
				await deps.requestProcessingSnapshot('stop-probe').catch(() => undefined);
				if (isStopSatisfied(result.outcome)) return;
				restore();
				appendFailure(m.chat_notice_stop_request_failed());
			})
			.catch((error) => {
				restore();
				appendFailure(errorDetail(error));
			});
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

	async createQueueEntryForChat(chatId: string, content: string): Promise<void> {
		await this.#queue.createForChat(chatId, content);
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
