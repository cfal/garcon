import { beforeEach, describe, expect, it, vi } from 'vitest';
import { getChatExecutionControl, moveQueuedInput, pauseChatQueue, resumeChatQueue } from '$lib/api/chats.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import { ApiError } from '$lib/api/client.js';
import { emptyChatExecutionControlState } from '$shared/chat-execution-control';
import {
	ConversationQueueController,
	type ConversationQueueControllerOptions,
} from '../conversation-queue-controller.svelte.js';
import { ConversationUiState, type ExecutionResponseReceiver } from '../conversation-ui-state.svelte.js';
import { submitIdempotentCommand } from '../idempotent-command.js';
import * as m from '$lib/paraglide/messages.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types.js';
import type { QueueEntry } from '$shared/queue-state';

vi.mock('$lib/api/chats.js', () => ({
	deleteQueuedInput: vi.fn(),
	getChatExecutionControl: vi.fn(),
	moveQueuedInput: vi.fn(),
	pauseChatQueue: vi.fn(),
	replaceQueuedInput: vi.fn(),
	resumeChatQueue: vi.fn(),
}));

function queueEntry(id: string, revision: number): QueueEntry {
	return {
		id,
		content: id,
		kind: 'turn',
		attachments: [],
		revision,
		createdAt: '2026-07-22T00:00:00.000Z',
		updatedAt: '2026-07-22T00:00:00.000Z',
	};
}

function chatRecord(): ChatSessionRecord {
	return {
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		projectPath: '/repo',
		orderGroup: 'normal',
		title: 'Chat 1',
		agentId: 'claude',
		model: 'opus',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		tags: [],
		agentOwnershipEpoch: null,
	};
}

function createHarness() {
	const sessions = {
		selectedChatId: 'chat-1' as string | null,
		byId: { 'chat-1': chatRecord() } as Record<string, ChatSessionRecord>,
	};
	const chatState = {
		activeChatId: 'chat-1' as string | null,
		clearLocalNotices: vi.fn(),
		appendLocalNotice: vi.fn(),
		appendLocalNoticeForChat: vi.fn(),
		loadMessages: vi.fn(async () => []),
		getCursor: vi.fn(() => ({ transcriptViewId: 'view-1', lastOrdinal: 0 })),
		getCursorForChat: vi.fn(() => ({ transcriptViewId: 'view-1', lastOrdinal: 0 })),
		clearLocalNoticesForChat: vi.fn(),
		upsertPendingUserInput: vi.fn(),
	};
	let inputText = '';
	let images: File[] = [];
	let draftRevision = 1;
	const composerState = {
		get inputText() {
			return inputText;
		},
		set inputText(value: string) {
			inputText = value;
			draftRevision += 1;
		},
		get images() {
			return images;
		},
		set images(value: File[]) {
			images = value;
			draftRevision += 1;
		},
		draftRevision: vi.fn((_chatId: string) => draftRevision),
		isDraftEmpty: vi.fn((_chatId: string) => inputText.length === 0 && images.length === 0),
		restoreDraftIfRevision: vi.fn(
			(
				_chatId: string,
				expectedRevision: number,
				text: string,
				restoredImages: readonly File[],
			) => {
				if (draftRevision !== expectedRevision) return false;
				inputText = text;
				images = [...restoredImages];
				draftRevision += 1;
				return true;
			},
		),
	};
	const conversationUi = {
		getExecutionControl: () => null,
		captureExecutionResponse: (): ExecutionResponseReceiver => ({
			setExecutionControlFromLiveUpdate: conversationUi.setExecutionControlFromLiveUpdate,
			setExecutionControlFromRefresh: conversationUi.setExecutionControlFromRefresh,
			setTransientFeedFromSnapshot: () => ({ kind: 'stale' }),
		}),
		setExecutionControlFromLiveUpdate: vi.fn(() => true),
		setExecutionControlFromRefresh: vi.fn(() => true),
		isExecutionControlSocketInstanceConfirmed: vi.fn(() => true),
		suppressSteerNotice: vi.fn(() => ({ discard: vi.fn(), flush: vi.fn() })),
	};
	const acceptedInputs = {
		enqueue: vi.fn(() => ({
			clientRequestId: 'request-1',
			clientMessageId: 'message-1',
			submit: vi.fn(async () => ({
				success: true as const,
				commandType: 'queue-entry-create',
				clientRequestId: 'request-1',
				chatId: 'chat-1',
				status: 'accepted' as const,
				acceptedAt: '2026-07-20T00:00:00.000Z',
				entryId: 'entry-1',
				control: emptyChatExecutionControlState('server-instance-test'),
			})),
		})),
		steerQueuedEntry: vi.fn(),
	};
	const scrollToBottom = vi.fn();
	const options = {
		get sessions() {
			return sessions;
		},
		get chatState() {
			return chatState;
		},
		get composerState() {
			return composerState;
		},
		get conversationUi() {
			return conversationUi;
		},
		get acceptedInputs() {
			return acceptedInputs;
		},
	} satisfies ConversationQueueControllerOptions;
	return {
		controller: new ConversationQueueController(options),
		sessions,
		chatState,
		composerState,
		conversationUi,
		acceptedInputs,
		scrollToBottom,
	};
}

function controllerWithConversationUi(
	harness: ReturnType<typeof createHarness>,
	conversationUi: ConversationUiState,
): ConversationQueueController {
	return new ConversationQueueController({
		get sessions() {
			return harness.sessions;
		},
		get chatState() {
			return harness.chatState;
		},
		get composerState() {
			return harness.composerState;
		},
		get conversationUi() {
			return conversationUi;
		},
		get acceptedInputs() {
			return harness.acceptedInputs;
		},
	} satisfies ConversationQueueControllerOptions);
}

function queueSteerError(
	errorCode: string,
	deliveryOutcome: 'not-sent' | 'unknown' | 'accepted',
	control: ReturnType<
		typeof emptyChatExecutionControlState
	> | null = emptyChatExecutionControlState('server-instance-test'),
	serverInstanceId = control?.serverInstanceId ?? 'server-instance-test',
): ApiError {
	return new ApiError(500, 'queued steer failed', errorCode, undefined, false, {
		success: false,
		error: 'queued steer failed',
		errorCode,
		retryable: false,
		deliveryOutcome,
		serverInstanceId,
		...(control ? { control } : {}),
	});
}

describe('ConversationQueueController', () => {
	beforeEach(() => {
		vi.resetAllMocks();
	});

	it.each(['refresh', 'mutation', 'conflict'] as const)('ignores a delayed intermediate-process %s without erasing a newer steer', async source => {
		const overlays = new ConversationTranscriptOverlayStore();
		const ui = new ConversationUiState((chatId, control) => { overlays.reconcileQueuedSteers(chatId, control); });
		const controller = controllerWithConversationUi(createHarness(), ui);
		ui.confirmExecutionControlSocketInstance('first');
		const reply = Promise.withResolvers<Awaited<ReturnType<typeof getChatExecutionControl>>>();
		vi.mocked(getChatExecutionControl).mockReturnValueOnce(reply.promise);
		vi.mocked(pauseChatQueue).mockReturnValueOnce(reply.promise);
		vi.mocked(resumeChatQueue).mockReturnValueOnce(reply.promise);
		let request: Promise<void>;
		switch (source) {
			case 'refresh':
				request = controller.startControlRefresh('chat-1');
				break;
			case 'mutation':
				request = controller.pauseForChat('chat-1');
				break;
			case 'conflict':
				request = controller.resumeForChat('chat-1', 'pause');
				break;
		}
		ui.markExecutionControlSocketDisconnected();
		const current = emptyChatExecutionControlState('third');
		current.queue.entries = [queueEntry('own', 1)];
		ui.setExecutionControlFromRefresh('chat-1', current);
		overlays.upsertOptimisticInput('chat-1', { chatId: 'chat-1', clientMessageId: 'input', content: 'guidance',
			createdAt: '2026-01-01T00:00:00.000Z', delivery: 'pending', placement: 'live-tail' }, 1);
		overlays.reconcileQueuedSteers('chat-1', current, {
			clientMessageId: 'input', entryId: 'own', serverInstanceId: 'third',
		});
		const intermediate = emptyChatExecutionControlState('second');
		if (source === 'conflict') {
			const error = new ApiError(409, 'conflict', 'QUEUE_PAUSE_CHANGED', undefined, false, {
				success: false, error: 'conflict', errorCode: 'QUEUE_PAUSE_CHANGED', retryable: false, control: intermediate,
			});
			reply.reject(error);
			await expect(request).rejects.toBe(error);
		} else {
			reply.resolve({ success: true, chatId: 'chat-1', control: intermediate });
			await request;
		}
		expect(ui.getExecutionControl('chat-1')).toEqual(current);
		expect(overlays.forChat('chat-1').optimisticInputs.map(input => input.clientMessageId)).toEqual(['input']);
		ui.confirmExecutionControlSocketInstance('third');
		expect(overlays.forChat('chat-1').optimisticInputs).toHaveLength(1);
	});

	it('restores the earliest failed concurrent submission after all requests settle', () => {
		const { controller, composerState, chatState } = createHarness();
		const first = controller.beginSubmission('chat-1');
		const second = controller.beginSubmission('chat-1');
		controller.recordComposerClear('chat-1', composerState.draftRevision('chat-1'));
		controller.recordSubmissionFailure('chat-1', {
			sequence: second,
			text: 'second',
			images: [],
		});
		controller.recordSubmissionFailure('chat-1', {
			sequence: first,
			text: 'first',
			images: [],
		});

		controller.finishSubmission('chat-1');
		expect(composerState.inputText).toBe('');
		controller.finishSubmission('chat-1');

		expect(composerState.inputText).toBe('first');
		expect(composerState.restoreDraftIfRevision).toHaveBeenCalledWith('chat-1', 1, 'first', []);
		expect(chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1');
	});

	it('does not overwrite composer text entered while a failed request was pending', () => {
		const { controller, composerState } = createHarness();
		const sequence = controller.beginSubmission('chat-1');
		controller.recordComposerClear('chat-1', composerState.draftRevision('chat-1'));
		controller.recordSubmissionFailure('chat-1', { sequence, text: 'failed', images: [] });
		composerState.inputText = 'new text';

		controller.finishSubmission('chat-1');

		expect(composerState.inputText).toBe('new text');
		expect(composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
	});

	it('applies refreshed execution control through the version-aware store method', async () => {
		const { controller, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		vi.mocked(getChatExecutionControl).mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control,
		});

		await controller.startControlRefresh('chat-1');

		expect(conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith('chat-1', control);
		expect(controller.pendingControlRefresh('chat-1')).toBeUndefined();
	});

	it('moves queue entries with stable identity and explicit concurrency preconditions', async () => {
		const { controller, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		vi.mocked(moveQueuedInput).mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-move',
			clientRequestId: 'request-move',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-07-22T00:00:00.000Z',
			entryId: 'entry-2',
			control,
		});

		await controller.moveForChat(
			'chat-1',
			queueEntry('entry-2', 4),
			queueEntry('entry-1', 3),
			'before',
			9,
		);

		expect(moveQueuedInput).toHaveBeenCalledOnce();
		expect(vi.mocked(moveQueuedInput).mock.calls[0]?.[0]).toMatchObject({
			chatId: 'chat-1',
			entryId: 'entry-2',
			targetEntryId: 'entry-1',
			placement: 'before',
			expectedReorderRevision: 9,
			expectedSourceRevision: 4,
			expectedTargetRevision: 3,
		});
		expect(conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			control,
		);
	});

	it('retries an ambiguous move once with the same client request id', async () => {
		const { controller } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		vi.mocked(moveQueuedInput)
			.mockRejectedValueOnce(new ApiError(500, 'Connection lost'))
			.mockResolvedValueOnce({
				success: true,
				commandType: 'queue-entry-move',
				clientRequestId: 'request-move',
				chatId: 'chat-1',
				status: 'duplicate',
				acceptedAt: '2026-07-22T00:00:00.000Z',
				entryId: 'entry-2',
				control,
			});

		await controller.moveForChat(
			'chat-1',
			queueEntry('entry-2', 1),
			queueEntry('entry-1', 1),
			'before',
			0,
		);

		expect(moveQueuedInput).toHaveBeenCalledTimes(2);
		const firstRequest = vi.mocked(moveQueuedInput).mock.calls[0]?.[0];
		const secondRequest = vi.mocked(moveQueuedInput).mock.calls[1]?.[0];
		expect(secondRequest?.clientRequestId).toBe(firstRequest?.clientRequestId);
		expect(secondRequest).toEqual(firstRequest);
	});

	it('refreshes the latest queue after an unconfirmed move outcome', async () => {
		const { controller, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		vi.mocked(moveQueuedInput)
			.mockRejectedValueOnce(new Error('network failure'))
			.mockRejectedValueOnce(new Error('network failure'));
		vi.mocked(getChatExecutionControl).mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control,
		});

		await expect(
			controller.moveForChat(
				'chat-1',
				queueEntry('entry-2', 1),
				queueEntry('entry-1', 1),
				'before',
				0,
			),
		).rejects.toMatchObject({ name: 'CommandOutcomeUnknownError' });

		expect(getChatExecutionControl).toHaveBeenCalledWith('chat-1');
		expect(conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith('chat-1', control);
	});

	it('preserves late move errors on their original chat after selection changes', () => {
		const { controller, sessions, chatState } = createHarness();
		sessions.selectedChatId = 'chat-2';
		chatState.activeChatId = 'chat-2';
		controller.handleControlErrorForChat(
			'chat-1',
			'move',
			new ApiError(409, 'conflict', 'QUEUE_ENTRY_REORDER_CONFLICT'),
		);
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_queue_move_conflict(),
		);
		delete sessions.byId['chat-1'];
		controller.handleControlErrorForChat('chat-1', 'move', new Error('late deleted chat'));
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledTimes(1);
	});

	it.each(['submitted', 'confirmed'] as const)('applies accepted queued steering control without duplicating pending event state (%s)', async steerAcknowledgement => {
		const { controller, acceptedInputs, chatState, conversationUi, scrollToBottom } =
			createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		const submit = vi.fn(async () => ({
			success: true as const,
			commandType: 'steer' as const,
			clientRequestId: 'request-steer',
			chatId: 'chat-1',
			status: 'accepted' as const,
			acceptedAt: '2026-08-02T00:00:00.000Z',
			turnId: 'turn-active',
			steerAcknowledgement,
			serverInstanceId: 'server-instance-test',
			control,
		}));
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit,
		});
		const entry = queueEntry('entry-head', 3);

		await controller.steerEntryForChat('chat-1', entry, 7);

		expect(chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		expect(acceptedInputs.steerQueuedEntry).toHaveBeenCalledWith({
			chatId: 'chat-1',
			transcriptViewId: 'view-1',
			entryId: 'entry-head',
			expectedRevision: 3,
			expectedReorderRevision: 7,
		});
		expect(conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			control,
		);
		expect(chatState.loadMessages).not.toHaveBeenCalled();
		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(scrollToBottom).not.toHaveBeenCalled();
	});

	it('shows a queued message kept as a pending steer without a notice', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => ({
				success: true as const,
				commandType: 'steer' as const,
				clientRequestId: 'request-steer',
				chatId: 'chat-1',
				status: 'accepted' as const,
				acceptedAt: '2026-09-30T00:00:00.000Z',
				delivery: 'queued' as const,
				entryId: 'entry-head',
				serverInstanceId: 'server-instance-test',
				control,
			})),
		});

		await controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7);

		expect(conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			control,
		);
		expect(chatState.loadMessages).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it('reports unconfirmed success without reading transcript history', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		conversationUi.isExecutionControlSocketInstanceConfirmed.mockReturnValue(false);
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => ({
				success: true as const,
				commandType: 'steer' as const,
				clientRequestId: 'request-steer',
				chatId: 'chat-1',
				status: 'accepted' as const,
				acceptedAt: '2026-08-02T00:00:00.000Z',
				turnId: 'turn-active',
				serverInstanceId: 'server-instance-test',
				control,
			})),
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).resolves.toBeUndefined();

		expect(chatState.loadMessages).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_steer_outcome_unconfirmed(),
			'steer',
		);
	});

	it('does not recreate a pending row when deleted-chat replay omits control', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => ({
				success: true as const,
				commandType: 'steer' as const,
				clientRequestId: 'request-steer',
				chatId: 'chat-1',
				status: 'duplicate' as const,
				acceptedAt: '2026-08-02T00:00:00.000Z',
				turnId: 'turn-active',
				serverInstanceId: 'server-instance-test',
			})),
		});

		await controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7);

		expect(conversationUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
		expect(chatState.loadMessages).not.toHaveBeenCalled();
		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
	});

	it('does not recreate execution control when a refresh settles after chat deletion', async () => {
		const { controller, sessions, conversationUi } = createHarness();
		let resolve!: (value: Awaited<ReturnType<typeof getChatExecutionControl>>) => void;
		vi.mocked(getChatExecutionControl).mockReturnValue(
			new Promise((finish) => {
				resolve = finish;
			}),
		);

		const refresh = controller.startControlRefresh('chat-1');
		delete sessions.byId['chat-1'];
		resolve({
			success: true,
			chatId: 'chat-1',
			control: emptyChatExecutionControlState('server-instance-test'),
		});
		await refresh;

		expect(conversationUi.setExecutionControlFromRefresh).not.toHaveBeenCalled();
	});

	it('leaves an explicitly unknown queued steer pending row to server events', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		const error = queueSteerError('STEER_OUTCOME_UNKNOWN', 'unknown', control);
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				throw error;
			}),
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith('chat-1', control);
		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.any(String),
			'steer',
		);
	});

	it('retains a structured unknown queued-steer outcome through an ambiguous retry', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		const structuredError = queueSteerError('STEER_OUTCOME_UNKNOWN', 'unknown', control);
		let attempts = 0;
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: () =>
				submitIdempotentCommand(async () => {
					attempts += 1;
					if (attempts === 1) throw structuredError;
					throw new TypeError('retry response was lost');
				}),
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toMatchObject({ name: 'CommandOutcomeUnknownError' });

		expect(attempts).toBe(2);
		expect(conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith('chat-1', control);
		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.any(String),
			'steer',
		);
	});

	it.each(['reply', 'socket'] as const)('suppresses the general steer receipt only in the sending browser (%s)', async arrival => {
		const harness = createHarness();
		const senderNotices = vi.fn();
		const otherNotices = vi.fn();
		const senderUi = new ConversationUiState(undefined, senderNotices);
		const otherUi = new ConversationUiState(undefined, otherNotices);
		const controller = controllerWithConversationUi(harness, senderUi);
		const entry = queueEntry('entry-head', 3);
		const control = emptyChatExecutionControlState('server-instance-test');
		control.version = 1;
		senderUi.setExecutionControlFromLiveUpdate(
			'chat-1',
			emptyChatExecutionControlState('server-instance-test'),
		);
		otherUi.setExecutionControlFromLiveUpdate(
			'chat-1',
			emptyChatExecutionControlState('server-instance-test'),
		);
		control.queue.recentlyDispatched = [{
			entryId: entry.id,
			revision: entry.revision,
			dispatchedAt: '2026-08-02T00:00:00.000Z',
			steerOutcome: 'not-sent',
		}];
		const error = queueSteerError('QUEUE_ENTRY_REORDER_CONFLICT', 'not-sent', control);
		harness.acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				if (arrival === 'socket') {
					senderUi.setExecutionControlFromLiveUpdate('chat-1', control);
					otherUi.setExecutionControlFromLiveUpdate('chat-1', control);
				}
				throw error;
			}),
		});

		await expect(controller.steerEntryForChat('chat-1', entry, 7)).rejects.toBe(error);
		if (arrival === 'reply') otherUi.setExecutionControlFromLiveUpdate('chat-1', control);

		expect(otherUi.getExecutionControl('chat-1')).toEqual(control);
		expect(senderNotices).not.toHaveBeenCalled();
		expect(otherNotices).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_pending_steer_not_sent(),
		);
		expect(harness.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.any(String),
			'steer',
		);
	});

	it.each(['not-sent', 'unknown'] as const)('releases a deferred steer receipt after queued delivery (%s)', async steerOutcome => {
		const harness = createHarness();
		const senderNotices = vi.fn();
		const otherNotices = vi.fn();
		const senderUi = new ConversationUiState(undefined, senderNotices);
		const otherUi = new ConversationUiState(undefined, otherNotices);
		senderUi.confirmExecutionControlSocketInstance('server-instance-test');
		const controller = controllerWithConversationUi(harness, senderUi);
		const entry = queueEntry('entry-head', 3);
		const control = emptyChatExecutionControlState('server-instance-test');
		control.version = 1;
		control.queue.recentlyDispatched = [{
			entryId: entry.id,
			revision: entry.revision,
			dispatchedAt: '2026-08-02T00:00:00.000Z',
			steerOutcome,
		}];
		senderUi.setExecutionControlFromLiveUpdate(
			'chat-1',
			emptyChatExecutionControlState('server-instance-test'),
		);
		otherUi.setExecutionControlFromLiveUpdate(
			'chat-1',
			emptyChatExecutionControlState('server-instance-test'),
		);
		harness.acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				senderUi.setExecutionControlFromLiveUpdate('chat-1', control);
				otherUi.setExecutionControlFromLiveUpdate('chat-1', control);
				return {
					success: true as const,
					commandType: 'steer' as const,
					clientRequestId: 'request-steer',
					chatId: 'chat-1',
					status: 'accepted' as const,
					acceptedAt: '2026-08-02T00:00:00.000Z',
					delivery: 'queued' as const,
					entryId: entry.id,
					serverInstanceId: 'server-instance-test',
					control,
				};
			}),
		});

		await controller.steerEntryForChat('chat-1', entry, 7);

		const expectedNotice = steerOutcome === 'not-sent'
			? m.chat_notice_pending_steer_not_sent()
			: m.chat_notice_pending_steer_unknown();
		expect(senderNotices).toHaveBeenCalledWith(
			'chat-1',
			steerOutcome === 'not-sent' ? 'error' : 'warning',
			expectedNotice,
		);
		expect(senderNotices).toHaveBeenCalledTimes(1);
		expect(otherNotices).toHaveBeenCalledWith(
			'chat-1',
			steerOutcome === 'not-sent' ? 'error' : 'warning',
			expectedNotice,
		);
		expect(otherNotices).toHaveBeenCalledTimes(1);
		expect(harness.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it('releases a reply-carried uncertain receipt after acknowledgement none', async () => {
		const harness = createHarness();
		const senderNotices = vi.fn();
		const otherNotices = vi.fn();
		const senderUi = new ConversationUiState(undefined, senderNotices);
		const otherUi = new ConversationUiState(undefined, otherNotices);
		senderUi.confirmExecutionControlSocketInstance('server-instance-test');
		const controller = controllerWithConversationUi(harness, senderUi);
		const entry = queueEntry('entry-head', 3);
		const control = emptyChatExecutionControlState('server-instance-test');
		control.version = 1;
		control.queue.recentlyDispatched = [{
			entryId: entry.id,
			revision: entry.revision,
			dispatchedAt: '2026-08-02T00:00:00.000Z',
			steerOutcome: 'unknown',
		}];
		senderUi.setExecutionControlFromLiveUpdate(
			'chat-1',
			emptyChatExecutionControlState('server-instance-test'),
		);
		otherUi.setExecutionControlFromLiveUpdate(
			'chat-1',
			emptyChatExecutionControlState('server-instance-test'),
		);
		harness.acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => ({
				success: true as const,
				commandType: 'steer' as const,
				clientRequestId: 'request-steer',
				chatId: 'chat-1',
				status: 'accepted' as const,
				acceptedAt: '2026-08-02T00:00:00.000Z',
				turnId: 'turn-active',
				serverInstanceId: 'server-instance-test',
				control,
			})),
		});

		await controller.steerEntryForChat('chat-1', entry, 7);
		otherUi.setExecutionControlFromLiveUpdate('chat-1', control);

		expect(senderNotices).toHaveBeenCalledWith(
			'chat-1',
			'warning',
			m.chat_notice_pending_steer_unknown(),
		);
		expect(senderNotices).toHaveBeenCalledTimes(1);
		expect(otherNotices).toHaveBeenCalledWith(
			'chat-1',
			'warning',
			m.chat_notice_pending_steer_unknown(),
		);
		expect(harness.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it('discards a deferred receipt when the sender reports an unconfirmed success', async () => {
		const harness = createHarness();
		const senderNotices = vi.fn();
		const senderUi = new ConversationUiState(undefined, senderNotices);
		const controller = controllerWithConversationUi(harness, senderUi);
		const entry = queueEntry('entry-head', 3);
		const control = emptyChatExecutionControlState('server-instance-test');
		control.version = 1;
		control.queue.recentlyDispatched = [{
			entryId: entry.id,
			revision: entry.revision,
			dispatchedAt: '2026-08-02T00:00:00.000Z',
			steerOutcome: 'unknown',
		}];
		senderUi.setExecutionControlFromLiveUpdate(
			'chat-1',
			emptyChatExecutionControlState('server-instance-test'),
		);
		harness.acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				senderUi.setExecutionControlFromLiveUpdate('chat-1', control);
				return {
					success: true as const,
					commandType: 'steer' as const,
					clientRequestId: 'request-steer',
					chatId: 'chat-1',
					status: 'accepted' as const,
					acceptedAt: '2026-08-02T00:00:00.000Z',
					delivery: 'queued' as const,
					entryId: entry.id,
					serverInstanceId: 'server-instance-test',
					control,
				};
			}),
		});

		await controller.steerEntryForChat('chat-1', entry, 7);

		expect(senderNotices).not.toHaveBeenCalled();
		expect(harness.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_steer_outcome_unconfirmed(),
			'steer',
		);
	});

	it('fences a successful queued-steer response from a superseded server without reading history', async () => {
		const harness = createHarness();
		const conversationUi = new ConversationUiState();
		const controller = controllerWithConversationUi(harness, conversationUi);
		const serverAControl = emptyChatExecutionControlState('server-a');
		const serverBControl = emptyChatExecutionControlState('server-b');
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		conversationUi.setExecutionControlFromLiveUpdate('chat-1', serverAControl);
		conversationUi.confirmExecutionControlSocketInstance('server-b');
		conversationUi.setExecutionControlFromLiveUpdate('chat-1', serverBControl);
		harness.acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => ({
				success: true as const,
				commandType: 'steer' as const,
				clientRequestId: 'request-steer',
				chatId: 'chat-1',
				status: 'accepted' as const,
				acceptedAt: '2026-08-02T00:00:00.000Z',
				turnId: 'turn-active',
				serverInstanceId: 'server-a',
				control: serverAControl,
			})),
		});

		await controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7);

		expect(conversationUi.getExecutionControl('chat-1')).toEqual(serverBControl);
		expect(harness.chatState.loadMessages).not.toHaveBeenCalled();
		expect(harness.chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(harness.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_steer_outcome_unconfirmed(),
			'steer',
		);
		expect(harness.scrollToBottom).not.toHaveBeenCalled();
		warn.mockRestore();
	});

	it('fences an unknown queued-steer response from a superseded server without reading history', async () => {
		const harness = createHarness();
		const conversationUi = new ConversationUiState();
		const controller = controllerWithConversationUi(harness, conversationUi);
		const serverAControl = emptyChatExecutionControlState('server-a');
		const serverBControl = emptyChatExecutionControlState('server-b');
		const error = queueSteerError('STEER_OUTCOME_UNKNOWN', 'unknown', serverAControl);
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);
		conversationUi.setExecutionControlFromLiveUpdate('chat-1', serverAControl);
		conversationUi.confirmExecutionControlSocketInstance('server-b');
		conversationUi.setExecutionControlFromLiveUpdate('chat-1', serverBControl);
		harness.acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				throw error;
			}),
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(conversationUi.getExecutionControl('chat-1')).toEqual(serverBControl);
		expect(harness.chatState.loadMessages).not.toHaveBeenCalled();
		expect(harness.chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(harness.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_steer_outcome_unconfirmed(),
			'steer',
		);
		expect(harness.scrollToBottom).not.toHaveBeenCalled();
		warn.mockRestore();
	});

	it('keeps definite queue conflicts out of the pending transcript', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		const error = queueSteerError('QUEUE_ENTRY_REORDER_CONFLICT', 'not-sent', control);
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				throw error;
			}),
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith('chat-1', control);
		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.any(String),
			'steer',
		);
	});

	it('refreshes only execution control and warns after an unstructured ambiguous failure', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		const error = new Error('transport failed twice');
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				throw error;
			}),
		});
		vi.mocked(getChatExecutionControl).mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control,
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith('chat-1', control);
		expect(chatState.loadMessages).not.toHaveBeenCalled();
		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_steer_outcome_unconfirmed(),
			'steer',
		);
	});

	it('accepts a control-free error notice only from the confirmed socket instance', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		const error = queueSteerError('QUEUE_STEER_RECOVERY_FAILED', 'not-sent', null);
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				throw error;
			}),
		});
		vi.mocked(getChatExecutionControl).mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control,
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(conversationUi.isExecutionControlSocketInstanceConfirmed).toHaveBeenCalledWith(
			'server-instance-test',
		);
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.any(String),
			'steer',
		);
	});

	it('rejects a queued-steer error whose envelope and control instances differ', async () => {
		const { controller, acceptedInputs, chatState, conversationUi } = createHarness();
		const control = emptyChatExecutionControlState('server-instance-test');
		const error = queueSteerError('STEER_OUTCOME_UNKNOWN', 'unknown', control, 'server-other');
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				throw error;
			}),
		});
		vi.mocked(getChatExecutionControl).mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control,
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith('chat-1', control);
		expect(conversationUi.isExecutionControlSocketInstanceConfirmed).not.toHaveBeenCalled();
		expect(chatState.loadMessages).not.toHaveBeenCalled();
		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_steer_outcome_unconfirmed(),
			'steer',
		);
	});

	it('uses a generic notice for a delayed error while socket authority is provisional', async () => {
		const harness = createHarness();
		const conversationUi = new ConversationUiState();
		const controller = controllerWithConversationUi(harness, conversationUi);
		const serverAControl = emptyChatExecutionControlState('server-a');
		const serverBControl = emptyChatExecutionControlState('server-b');
		conversationUi.confirmExecutionControlSocketInstance('server-a');
		conversationUi.setExecutionControlFromLiveUpdate('chat-1', serverAControl);
		conversationUi.markExecutionControlSocketDisconnected();
		conversationUi.setExecutionControlFromLiveUpdate('chat-1', serverBControl);
		const error = queueSteerError('STEER_OUTCOME_UNKNOWN', 'unknown', serverAControl);
		harness.acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				throw error;
			}),
		});
		const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined);

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(harness.chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(harness.chatState.loadMessages).not.toHaveBeenCalled();
		expect(harness.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			m.chat_notice_steer_outcome_unconfirmed(),
			'steer',
		);
		expect(harness.scrollToBottom).not.toHaveBeenCalled();
		conversationUi.confirmExecutionControlSocketInstance('server-b');
		expect(conversationUi.getExecutionControl('chat-1')).toEqual(serverBControl);
		warn.mockRestore();
	});

	it('keeps a late queued-steer result on its admitted chat after a switch', async () => {
		const { controller, acceptedInputs, chatState, sessions, scrollToBottom } = createHarness();
		const error = queueSteerError('STEER_OUTCOME_UNKNOWN', 'unknown');
		acceptedInputs.steerQueuedEntry.mockReturnValue({
			clientRequestId: 'request-steer',
			clientMessageId: 'message-steer',
			submit: vi.fn(async () => {
				sessions.selectedChatId = 'chat-2';
				chatState.activeChatId = 'chat-2';
				throw error;
			}),
		});

		await expect(
			controller.steerEntryForChat('chat-1', queueEntry('entry-head', 3), 7),
		).rejects.toBe(error);

		expect(chatState.upsertPendingUserInput).not.toHaveBeenCalled();
		expect(chatState.loadMessages).not.toHaveBeenCalled();
		expect(chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.any(String),
			'steer',
		);
		expect(scrollToBottom).not.toHaveBeenCalled();
	});
});
