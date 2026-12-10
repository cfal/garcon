import type { ChatImage } from '$shared/chat-types';
import type { ChatListEntry } from '$shared/chat-list';
import type { ChatSessionRecord, ChatStartupConfig } from '$lib/chat/sessions/chat-session-types';
import type { SessionControllerDeps } from './conversation-session-controller.svelte.js';
import type { AcceptedInputSubmissionService } from './accepted-input-submission-service.js';
import type { ConversationQueueController } from './conversation-queue-controller.svelte.js';
import type { ConversationSubmissionOutcome } from './conversation-submission-outcome.js';
import { errorDetail, optimisticUserInput } from './conversation-submission-helpers.js';
import { settleSubmissionFailure } from './submission-settlement.js';
import { CommandOutcomeUnknownError } from './idempotent-command.js';
import { steerFailureNotice } from './steer-failure-notice.js';
import {
	steerShortcutRejectionNotice,
	steerSubmissionRejection,
} from './steer-submission-policy.js';
import * as m from '$lib/paraglide/messages.js';
import { ApiError } from '$lib/api/client.js';
import type { ProjectTarget } from '$shared/project-resolution';
import { effectiveExecutorId } from '$shared/executors';
import type { AgentHandoffRequest, QueueDestination } from '$shared/chat-command-contracts';

type RouteDeps = Pick<
	SessionControllerDeps,
	| 'sessions'
	| 'chatState'
	| 'composerState'
	| 'lifecycle'
	| 'trackTurnReply'
	| 'conversationUi'
	| 'startupCoordinator'
	| 'scrollToBottom'
	| 'onProjectUnavailable'
>;

export interface SubmissionContext {
	chatId: string;
	chat: ChatSessionRecord;
	startup: ChatStartupConfig | undefined;
	text: string;
	content: string;
	contentMode: 'literal' | undefined;
	contentFormat?: 'plain' | 'markdown';
	model?: string;
	expectedAgentId?: string;
	expectedAgentOwnershipEpoch?: string;
	expectedQueueDestination?: QueueDestination;
	// Hands the chat off before this message runs; same-agent overrides come from its target.
	handoff?: AgentHandoffRequest;
	images: ChatImage[];
	previousText: string;
	previousImages: File[];
	ownsComposer: boolean;
	composerRevisionAfterClear: number | null;
}

type DraftSubmissionContext = Omit<SubmissionContext, 'startup'> & {
	startup: ChatStartupConfig;
};

export function rejectMissingDraftStartup(
	deps: Pick<RouteDeps, 'chatState'>,
	chatId: string,
): ConversationSubmissionOutcome {
	deps.chatState.appendLocalNoticeForChat(
		chatId,
		'error',
		m.chat_notice_failed_start_chat({ detail: m.chat_notice_missing_draft_startup() }),
	);
	return 'rejected';
}

export function restoreAutomaticStartDraft(
	deps: Pick<RouteDeps, 'composerState' | 'sessions'>,
	chatId: string,
	text: string,
	attachments: readonly File[],
): void {
	const draft = deps.composerState.draftSnapshot(chatId);
	const retainedText = draft.text.includes(text)
		? draft.text
		: [text, draft.text].filter(Boolean).join('\n\n');
	deps.composerState.restoreDraftIfRevision(chatId, draft.revision, retainedText, [
		...new Set([...attachments, ...draft.attachments]),
	]);
	// A blocked automatic start becomes an editable draft, never a reconnect retry.
	deps.sessions.patchDraftStartup(chatId, { firstMessage: '', initialImages: [] });
}

export function rejectUnavailableDraftStart(
	deps: Pick<RouteDeps, 'chatState'>,
	chatId: string,
): ConversationSubmissionOutcome {
	deps.chatState.appendLocalNoticeForChat(
		chatId,
		'error',
		m.chat_notice_failed_start_chat({
			detail:
				'Executor or model catalog is unavailable. The initial prompt is kept in the composer.',
		}),
	);
	return 'rejected';
}

export async function submitQueueRoute(
	deps: RouteDeps,
	acceptedInputs: AcceptedInputSubmissionService,
	queue: ConversationQueueController,
	context: SubmissionContext,
	trackHandoffReceipt?: (clientMessageId: string) => void,
): Promise<ConversationSubmissionOutcome> {
	const sequence = queue.beginSubmission(context.chatId);
	const response = deps.conversationUi.captureExecutionResponse();
	// Clears before awaiting the network so typing during the request survives.
	const clearedRevision = clearOwnedComposer(deps, context);
	if (clearedRevision !== null) queue.recordComposerClear(context.chatId, clearedRevision);
	const submission = acceptedInputs.enqueue({
		chatId: context.chatId,
		transcriptViewId: requireTranscriptView(deps, context.chatId),
		content: context.content,
		expectedModel: context.model,
		...(context.expectedQueueDestination ? { expectedQueueDestination: context.expectedQueueDestination } : {}),
		expectedAgentId: context.expectedAgentId,
		expectedAgentOwnershipEpoch: context.expectedAgentOwnershipEpoch,
		...(context.handoff ? { handoff: context.handoff } : {}),
		images: context.images.length > 0 ? context.images : undefined,
		excludedResendOrdinals: [...deps.chatState.excludedResendOrdinals],
	});
	trackHandoffReceipt?.(submission.clientMessageId);
	try {
		const result = await submission.submit();
		response.setExecutionControlFromLiveUpdate(context.chatId, result.control);
		deps.chatState.clearResendExclusions();
		return 'accepted';
	} catch (error) {
		// Awaited so the failure is recorded before finishSubmission decides on restoration.
		return await settleSubmissionFailure(deps, context, error, {
			unknownNotice: m.chat_notice_queue_outcome_unconfirmed(),
			rejectedNotice: (failure) =>
				m.chat_notice_failed_queue_message({
					detail: errorDetail(failure),
					content: context.ownsComposer ? context.previousText : context.text,
				}),
			restoreRejected: () =>
				queue.recordSubmissionFailure(context.chatId, {
					sequence,
					text: context.previousText,
					images: context.previousImages,
				}),
			refreshControl: () => queue.startControlRefresh(context.chatId),
			onRejected: (failure) => {
				if (failure instanceof ApiError && failure.errorCode === 'STALE_CHAT_OWNERSHIP') {
					void queue.startControlRefresh(context.chatId);
				}
				refreshUnavailableProject(deps, context, failure);
			},
		});
	} finally {
		queue.finishSubmission(context.chatId);
	}
}

export async function submitSteerRoute(
	deps: RouteDeps,
	acceptedInputs: AcceptedInputSubmissionService,
	context: SubmissionContext,
): Promise<ConversationSubmissionOutcome> {
	const transcriptViewId = requireTranscriptView(deps, context.chatId);
	// The acknowledgement stays bound to the submitting UI across the request.
	const conversationUi = deps.conversationUi;
	const chatId = context.chatId;
	const response = conversationUi.captureExecutionResponse();
	const submission = acceptedInputs.steer({
		chatId: context.chatId,
		transcriptViewId,
		content: context.content,
		whenTurnUnavailable: 'queue',
	});
	deps.chatState.upsertOptimisticUserInput({
		...optimisticUserInput(context.chatId, context.content, [], submission.clientMessageId, context.contentMode, context.contentFormat),
		placement: 'live-tail',
	});
	if (deps.sessions.selectedChatId === context.chatId) deps.scrollToBottom();
	const clearedComposerRevision = clearOwnedComposer(deps, context);
	try {
		const result = await submission.submit();
		if (result.delivery === 'queued') {
			const receipt = {
				clientMessageId: submission.clientMessageId,
				serverInstanceId: result.control.serverInstanceId,
				entryId: result.entryId,
			};
			response.setExecutionControlFromLiveUpdate(chatId, result.control);
			deps.chatState.acceptQueuedSteer(chatId, receipt, conversationUi.getExecutionControl(chatId));
		} else {
			deps.chatState.markOptimisticUserInputDelivered(chatId, submission.clientMessageId);
		}
		return 'accepted';
	} catch (error) {
		const outcomeUnknown = error instanceof CommandOutcomeUnknownError;
		if (!outcomeUnknown) {
			deps.chatState.clearOptimisticUserInput(context.chatId, submission.clientMessageId);
			restoreSteerComposer(deps, context, clearedComposerRevision);
		} else {
			deps.chatState.anchorUnconfirmedSteer(context.chatId, submission.clientMessageId);
		}
		deps.chatState.appendLocalNoticeForChat(
			context.chatId,
			'error',
			outcomeUnknown ? m.chat_notice_steer_outcome_unconfirmed() : steerFailureNotice(error),
		);
		return outcomeUnknown ? 'unknown' : 'rejected';
	}
}

export function submitSteerPreferenceRoute(
	deps: RouteDeps,
	acceptedInputs: AcceptedInputSubmissionService,
	input: {
		chatId: string;
		chat: ChatSessionRecord;
		text: string;
		supportsSteering: boolean;
		contentMode: 'literal' | undefined;
		contentFormat?: 'plain' | 'markdown';
	},
): Promise<ConversationSubmissionOutcome> {
	const rejection = steerSubmissionRejection({
		prompt: input.text,
		supportsSteering: input.supportsSteering,
		attachmentCount: deps.composerState.images.length,
	});
	if (rejection) {
		deps.chatState.appendLocalNoticeForChat(
			input.chatId,
			'error',
			steerShortcutRejectionNotice(rejection),
		);
		return Promise.resolve('rejected');
	}

	return submitSteerRoute(deps, acceptedInputs, {
		chatId: input.chatId,
		chat: input.chat,
		startup: deps.sessions.startupByChatId[input.chatId],
		text: input.text,
		content: input.text,
		contentMode: input.contentMode,
		contentFormat: input.contentFormat,
		images: [],
		previousText: deps.composerState.inputText,
		previousImages: [...deps.composerState.images],
		ownsComposer: true,
		composerRevisionAfterClear: null,
	});
}

export async function submitDraftRoute(
	deps: RouteDeps,
	acceptedInputs: AcceptedInputSubmissionService,
	context: DraftSubmissionContext,
): Promise<ConversationSubmissionOutcome> {
	const { chatId, chat, startup } = context;
	const submission = acceptedInputs.start({
		chatId,
		executorId: startup.executorId,
		agentId: startup.agentId,
		projectPath: chat.projectPath,
		model: startup.model,
		apiProviderId: startup.apiProviderId ?? null,
		modelEndpointId: startup.modelEndpointId ?? null,
		modelProtocol: startup.modelProtocol ?? null,
		permissionMode: startup.permissionMode,
		thinkingMode: startup.thinkingMode,
		agentSettings: startup.agentSettings,
		command: context.text,
		images: context.images.length > 0 ? context.images : undefined,
		tags: startup.tags,
		orderedPreambleIds: startup.orderedPreambleIds,
	});
	const composerRevisionAfterClear = beginOptimisticInput(
		deps,
		context,
		submission.clientMessageId,
	);
	deps.startupCoordinator.beginLocalStartup(chatId);
	const pendingReply = deps.trackTurnReply(chatId);
	try {
		const response = await submission.submit();
		deps.chatState.markOptimisticUserInputDelivered(context.chatId, submission.clientMessageId);
		deps.sessions.applyStartEntry(response.chat);
		if (!pendingReply.apply(response)) {
			deps.startupCoordinator.completeStartup(chatId);
		}
		return 'accepted';
	} catch (error) {
		console.error('[SessionController] Failed to start chat:', error);
		deps.startupCoordinator.completeStartup(chatId);
		return settleSubmissionFailure(deps, context, error, {
			clientMessageId: submission.clientMessageId,
			composerRevisionAfterClear,
			unknownNotice: m.chat_notice_delivery_outcome_unconfirmed(),
			rejectedNotice: (failure) =>
				m.chat_notice_failed_start_chat({ detail: errorDetail(failure) }),
			onRejected: (failure) => {
				deps.lifecycle.clearTurnStatus(chatId);
				deps.sessions.applyProcessingEvent(chatId, null);
				refreshUnavailableProject(deps, context, failure);
			},
		});
	} finally {
		pendingReply.dispose();
	}
}

export async function submitRunRoute(
	deps: RouteDeps,
	acceptedInputs: AcceptedInputSubmissionService,
	queue: ConversationQueueController,
	context: SubmissionContext,
): Promise<ConversationSubmissionOutcome> {
	const submission = acceptedInputs.run({
		chatId: context.chatId,
		transcriptViewId: requireTranscriptView(deps, context.chatId),
		command: context.text,
		...(context.model === undefined || context.handoff ? {} : { model: context.model }),
		expectedAgentId: context.expectedAgentId,
		expectedAgentOwnershipEpoch: context.expectedAgentOwnershipEpoch,
		...(context.handoff ? { handoff: context.handoff } : {}),
		images: context.images.length > 0 ? context.images : undefined,
		excludedResendOrdinals: [...deps.chatState.excludedResendOrdinals],
	});
	const composerRevisionAfterClear = beginOptimisticInput(
		deps,
		context,
		submission.clientMessageId,
	);
	const pendingReply = deps.trackTurnReply(context.chatId);
	try {
		const response = await submission.submit();
		deps.chatState.markOptimisticUserInputDelivered(context.chatId, submission.clientMessageId);
		deps.chatState.clearResendExclusions();
		if (context.handoff && response.chat) reconcileRunHandoff(deps, context.handoff, response.chat);
		pendingReply.apply(response);
		if (response.tagMutation) {
			void deps.sessions.observeCommandTagMutation(context.chatId, response.tagMutation);
		}
		return 'accepted';
	} catch (error) {
		return settleSubmissionFailure(deps, context, error, {
			clientMessageId: submission.clientMessageId,
			composerRevisionAfterClear,
			unknownNotice: m.chat_notice_delivery_outcome_unconfirmed(),
			rejectedNotice: (failure) =>
				m.chat_notice_failed_send_message({ detail: errorDetail(failure) }),
			refreshOnAdmissionConflict: true,
			refreshControl: () => queue.settleControlRefresh(queue.startControlRefresh(context.chatId)),
			onRejected: (failure) => refreshUnavailableProject(deps, context, failure),
		});
	} finally {
		pendingReply.dispose();
	}
}

// Applies the new owner at once, unless a newer projection already moved past this handoff.
function reconcileRunHandoff(
	deps: RouteDeps,
	handoff: AgentHandoffRequest,
	chat: ChatListEntry,
): void {
	if (deps.sessions.byId[chat.id]?.agentOwnershipEpoch !== handoff.expectedAgentOwnershipEpoch)
		return;
	deps.sessions.reconcileAcceptedHandoffProjection(chat);
}

function refreshUnavailableProject(
	deps: RouteDeps,
	context: SubmissionContext,
	error: unknown,
): void {
	if (!(error instanceof ApiError) || error.errorCode !== 'PROJECT_UNAVAILABLE') return;
	// A carried handoff runs in its target's folder, which may sit on another executor.
	const handoffTarget = context.handoff?.target;
	const chatExecutorId = effectiveExecutorId(context.chat.executorId);
	const executorId = effectiveExecutorId(handoffTarget?.executorId ?? chatExecutorId);
	const projectPath = handoffTarget?.projectPath ?? context.chat.projectPath;
	const chatLocation = executorId === chatExecutorId && projectPath === context.chat.projectPath;
	const target: ProjectTarget =
		context.chat.status === 'draft' || !chatLocation
			? { kind: 'path', executorId, projectPath }
			: { kind: 'chat', executorId, chatId: context.chatId, projectPath };
	try {
		void Promise.resolve(deps.onProjectUnavailable?.(target)).catch(() => undefined);
	} catch {
		// Availability refresh is ancillary to the definitive submission result.
	}
}

function requireTranscriptView(deps: RouteDeps, chatId: string): string {
	const transcriptViewId = deps.chatState.getCursorForChat(chatId).transcriptViewId;
	if (!transcriptViewId) throw new Error(`Transcript view is not loaded for ${chatId}`);
	return transcriptViewId;
}

function beginOptimisticInput(
	deps: RouteDeps,
	context: SubmissionContext,
	clientMessageId: string,
): number | null {
	deps.chatState.upsertOptimisticUserInput(
		optimisticUserInput(context.chatId, context.text, context.images, clientMessageId, context.contentMode, context.contentFormat),
	);
	if (deps.sessions.selectedChatId === context.chatId) deps.scrollToBottom();
	const composerRevisionAfterClear = clearOwnedComposer(deps, context);
	return composerRevisionAfterClear;
}

function clearOwnedComposer(deps: RouteDeps, context: SubmissionContext): number | null {
	if (!context.ownsComposer) return null;
	if (context.composerRevisionAfterClear !== null) return context.composerRevisionAfterClear;
	return deps.composerState.clearAfterSubmit(context.chatId);
}

function restoreSteerComposer(
	deps: RouteDeps,
	context: SubmissionContext,
	clearedComposerRevision: number | null,
): void {
	if (!context.ownsComposer || clearedComposerRevision === null) return;
	deps.composerState.restoreDraftIfRevision(
		context.chatId,
		clearedComposerRevision,
		context.previousText,
		context.previousImages,
	);
}
