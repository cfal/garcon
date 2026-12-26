import {
	mockGetChatExecutionControl,
	mockPauseChatQueue,
	mockResumeChatQueue,
	mockRunChat,
	mockCreateQueuedInput,
	mockDeleteQueuedInput,
	mockReplaceQueuedInput,
	mockSteerQueuedEntry,
	flushPromises,
	createRunningChat,
	emptyControl,
	controlWithQueue,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { createQueuedInput, getChatExecutionControl } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import type { QueueEntry } from '$shared/queue-state';

describe('ConversationSessionController', () => {
	it('queues text while a turn is processing without adding a transcript user message', async () => {
		const chat = createRunningChat({ isProcessing: true, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'queue this';
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queue',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			entryId: 'entry-1',
			control: controlWithQueue(
				{
					entries: [
						{
							id: 'entry-1',
							content: 'queue this',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:00.000Z',
							updatedAt: '2026-05-14T00:00:00.000Z',
						},
					],
					recentlyDispatched: [],
				},
				{
					version: 1,
					updatedAt: '2026-05-14T00:00:00.000Z',
				},
			),
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockCreateQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			clientMessageId: expect.any(String),
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			content: 'queue this',
			expectedAgentId: 'claude',
			expectedAgentOwnershipEpoch: 'epoch-1',
			expectedQueueDestination: {
				agentId: 'claude',
				executorId: 'local',
				projectPath: '/workspace/project',
				tailEntryId: null,
			},
			expectedModel: undefined,
			excludedResendOrdinals: [],
		});
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.chatState.chatMessages).toHaveLength(0);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1');
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			expect.objectContaining({
				queue: expect.objectContaining({
					entries: expect.arrayContaining([expect.objectContaining({ id: 'entry-1' })]),
				}),
			}),
		);
	});

	it('does not restore a queued draft when both same-ID attempts have ambiguous outcomes', async () => {
		const chat = createRunningChat({ isProcessing: true, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'possibly queued';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockCreateQueuedInput.mockRejectedValue(new TypeError('connection closed'));

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockCreateQueuedInput).toHaveBeenCalledTimes(2);
		expect(mockCreateQueuedInput.mock.calls[1][0]).toEqual(mockCreateQueuedInput.mock.calls[0][0]);
		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'warning',
			content:
				'Could not confirm whether the message was added to the queue. Check the queue before sending it again.',
		});
	});

	it('creates a distinct entry when an idle chat already has queued input', async () => {
		const chat = createRunningChat({ isProcessing: false, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'second queued message';
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue(
				{
					entries: [
						{
							id: 'entry-1',
							content: 'first queued message',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:00.000Z',
							updatedAt: '2026-05-14T00:00:00.000Z',
						},
					],
					recentlyDispatched: [],
					pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
				},
				{
					version: 1,
					updatedAt: '2026-05-14T00:00:00.000Z',
				},
			),
		);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queue-2',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-2',
			control: controlWithQueue(
				{
					entries: [
						{
							id: 'entry-1',
							content: 'first queued message',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:00.000Z',
							updatedAt: '2026-05-14T00:00:00.000Z',
						},
						{
							id: 'entry-2',
							content: 'second queued message',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-05-14T00:00:01.000Z',
							updatedAt: '2026-05-14T00:00:01.000Z',
						},
					],
					recentlyDispatched: [],
					pause: null,
				},
				{
					version: 2,
					updatedAt: '2026-05-14T00:00:01.000Z',
				},
			),
		});

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockCreateQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			clientMessageId: expect.any(String),
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			content: 'second queued message',
			expectedAgentId: 'claude',
			expectedAgentOwnershipEpoch: 'epoch-1',
			expectedQueueDestination: {
				agentId: 'claude',
				executorId: 'local',
				projectPath: '/workspace/project',
				tailEntryId: null,
			},
			expectedModel: undefined,
			excludedResendOrdinals: [],
		});
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('queues attachments behind existing queued input', async () => {
		const chat = createRunningChat({ isProcessing: false, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'queue with attachment';
		deps.composerState.images = [new File(['image'], 'test.png', { type: 'image/png' })];
		const queuedEntry: QueueEntry = {
			id: 'entry-1',
			content: 'first queued message',
			kind: 'turn',
			attachments: [],
			revision: 1,
			createdAt: '2026-05-14T00:00:00.000Z',
			updatedAt: '2026-05-14T00:00:00.000Z',
		};
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue(
				{
					entries: [queuedEntry],
					recentlyDispatched: [],
					pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
				},
				{ version: 1, updatedAt: '2026-05-14T00:00:00.000Z' },
			),
		);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queue-image',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-2',
			control: controlWithQueue(
				{
					entries: [
						queuedEntry,
						{
							...queuedEntry,
							id: 'entry-2',
							content: 'queue with attachment',
							attachments: [{ name: 'test.png', mimeType: 'image/png' }],
						},
					],
					recentlyDispatched: [],
					pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
				},
				{ version: 2, updatedAt: '2026-05-14T00:00:01.000Z' },
			),
		});

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				content: 'queue with attachment',
				images: [
					{
						data: 'data:image/png;base64,aW1hZ2U=',
						name: 'test.png',
						mimeType: 'image/png',
					},
				],
			}),
		);
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		expect(deps.composerState.images).toEqual([]);
	});

	it('restores queued attachments to the composer when the queue rejects them', async () => {
		const chat = createRunningChat({ isProcessing: true, status: 'running' });
		const { deps } = createDeps(chat);
		const image = new File(['image'], 'test.png', { type: 'image/png' });
		deps.composerState.inputText = 'queue with attachment';
		deps.composerState.images = [image];
		mockCreateQueuedInput.mockRejectedValueOnce(
			new ApiError(422, 'Attachments unsupported for agent: claude', 'UNSUPPORTED_AGENT'),
		);

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('rejected');
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({ images: [expect.objectContaining({ name: 'test.png' })] }),
		);
		expect(deps.composerState.inputText).toBe('queue with attachment');
		expect(deps.composerState.images).toEqual([image]);
	});

	it('starts directly once a dequeued entry has left the visible queue', async () => {
		const chat = createRunningChat({ isProcessing: false, status: 'running' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'wait behind the in-flight entry';
		const dispatchingControl: ChatExecutionControlState = controlWithQueue(
			{
				entries: [],
				recentlyDispatched: [
					{
						entryId: 'entry-sending',
						revision: 1,
						dispatchedAt: '2026-05-14T00:00:00.000Z',
					},
				],
				pause: null,
			},
			{
				version: 2,
				updatedAt: '2026-05-14T00:00:00.000Z',
			},
		);
		deps.conversationUi.getExecutionControl.mockReturnValue(dispatchingControl);
		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ command: 'wait behind the in-flight entry' }),
		);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it('waits for chat-switch queue reconciliation before choosing run or queue', async () => {
		const queueRefresh =
			Promise.withResolvers<Awaited<ReturnType<typeof getChatExecutionControl>>>();
		mockGetChatExecutionControl.mockReturnValueOnce(queueRefresh.promise);
		const { deps } = createDeps(createRunningChat({ isProcessing: false, status: 'running' }));
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitch('chat-1');
		deps.composerState.inputText = 'preserve FIFO';

		const submission = controller.submitForChat('chat-1');
		await flushPromises();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();

		const pausedControl: ChatExecutionControlState = controlWithQueue(
			{
				entries: [
					{
						id: 'entry-1',
						content: 'first',
						kind: 'turn',
						attachments: [],
						revision: 1,
						createdAt: '2026-05-14T00:00:00.000Z',
						updatedAt: '2026-05-14T00:00:00.000Z',
					},
				],
				recentlyDispatched: [],
				pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-05-14T00:00:00.000Z' },
			},
			{
				version: 1,
				updatedAt: '2026-05-14T00:00:00.000Z',
			},
		);
		queueRefresh.resolve({ success: true, chatId: 'chat-1', control: pausedControl });
		deps.conversationUi.getExecutionControl.mockReturnValue(pausedControl);
		const queueReply = Promise.withResolvers<Awaited<ReturnType<typeof createQueuedInput>>>();
		mockCreateQueuedInput.mockReturnValueOnce(queueReply.promise);
		await vi.waitFor(() => {
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({ chatId: 'chat-1', content: 'preserve FIFO' }),
			);
		});
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
		queueReply.resolve({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queued',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-2',
			control: pausedControl,
		});
		await submission;

		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('does not let out-of-order queue failures overwrite newer composer text', async () => {
		const firstRequest = Promise.withResolvers<Awaited<ReturnType<typeof createQueuedInput>>>();
		const secondRequest = Promise.withResolvers<Awaited<ReturnType<typeof createQueuedInput>>>();
		mockCreateQueuedInput
			.mockReturnValueOnce(firstRequest.promise)
			.mockReturnValueOnce(secondRequest.promise);
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = 'first queued message';
		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'second queued message';
		const secondSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'newer unsent draft';

		firstRequest.reject(new Error('first failed'));
		await firstSubmission;
		secondRequest.reject(new Error('second failed'));
		await secondSubmission;

		expect(deps.composerState.inputText).toBe('newer unsent draft');
	});

	it('restores an earlier failed rapid submission after a later submission succeeds', async () => {
		const firstRequest = Promise.withResolvers<Awaited<ReturnType<typeof createQueuedInput>>>();
		const secondRequest = Promise.withResolvers<Awaited<ReturnType<typeof createQueuedInput>>>();
		mockCreateQueuedInput
			.mockReturnValueOnce(firstRequest.promise)
			.mockReturnValueOnce(secondRequest.promise);
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = 'first queued message';
		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'second queued message';
		const secondSubmission = controller.submitForChat('chat-1');
		await flushPromises();

		firstRequest.reject(new Error('first failed'));
		await firstSubmission;
		secondRequest.resolve({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-second',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:01.000Z',
			entryId: 'entry-second',
			control: controlWithQueue(
				{},
				{
					version: 2,
					updatedAt: '2026-05-14T00:00:01.000Z',
				},
			),
		});
		await secondSubmission;

		expect(deps.composerState.inputText).toBe('first queued message');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('first queued message'),
		);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('chat-1');
	});

	it('retries queue creation with the same command identity', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const nextControl = controlWithQueue(
			{},
			{
				version: 3,
				updatedAt: '2026-05-14T00:00:02.000Z',
			},
		);
		mockCreateQueuedInput
			.mockRejectedValueOnce(new TypeError('connection closed'))
			.mockResolvedValueOnce({
				success: true,
				commandType: 'queue-entry-create',
				clientRequestId: 'req-create',
				chatId: 'chat-1',
				status: 'duplicate',
				acceptedAt: '2026-05-14T00:00:02.000Z',
				entryId: 'entry-2',
				control: nextControl,
			});

		await new ConversationSessionController(deps).createQueueEntryForChat(
			'chat-1',
			'recovered draft',
			{
				agentId: 'claude',
				executorId: 'local',
				projectPath: '/workspace/project',
				model: 'sonnet',
			},
		);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledExactlyOnceWith('chat-1');

		expect(mockCreateQueuedInput).toHaveBeenCalledTimes(2);
		expect(mockCreateQueuedInput.mock.calls[1][0]).toEqual(mockCreateQueuedInput.mock.calls[0][0]);
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			nextControl,
		);
	});

	it('replaces and deletes queued entries by ID through separate commands', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const nextControl = controlWithQueue(
			{},
			{
				version: 3,
				updatedAt: '2026-05-14T00:00:02.000Z',
			},
		);
		mockReplaceQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-replace',
			clientRequestId: 'req-replace',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:02.000Z',
			entryId: 'entry-2',
			control: nextControl,
		});
		mockDeleteQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-delete',
			clientRequestId: 'req-delete',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:03.000Z',
			entryId: 'entry-3',
			control: nextControl,
		});
		const controller = new ConversationSessionController(deps);

		await controller.replaceQueueEntryForChat('chat-1', 'entry-2', 'edited', 4);
		await controller.deleteQueueEntryFromPanelForChat('chat-1', 'entry-3');

		expect(mockReplaceQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			chatId: 'chat-1',
			entryId: 'entry-2',
			content: 'edited',
			expectedRevision: 4,
		});
		expect(mockDeleteQueuedInput).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			chatId: 'chat-1',
			entryId: 'entry-3',
		});
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledTimes(2);
	});

	it('applies a conflict queue snapshot before rethrowing the edit error', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const conflictControl = controlWithQueue(
			{
				entries: [
					{
						id: 'entry-1',
						content: 'edited elsewhere',
						kind: 'turn',
						attachments: [],
						revision: 2,
						createdAt: '2026-05-14T00:00:00.000Z',
						updatedAt: '2026-05-14T00:00:01.000Z',
					},
				],
				recentlyDispatched: [],
				pause: null,
			},
			{
				version: 2,
				updatedAt: '2026-05-14T00:00:01.000Z',
			},
		);
		const error = new ApiError(
			409,
			'This queued message changed before it could be saved',
			'QUEUE_ENTRY_REVISION_CONFLICT',
			undefined,
			false,
			{
				success: false,
				error: 'This queued message changed before it could be saved',
				errorCode: 'QUEUE_ENTRY_REVISION_CONFLICT',
				retryable: false,
				control: conflictControl,
			},
		);
		mockReplaceQueuedInput.mockRejectedValueOnce(error);
		const controller = new ConversationSessionController(deps);

		await expect(
			controller.replaceQueueEntryForChat('chat-1', 'entry-1', 'local draft', 1),
		).rejects.toBe(error);
		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			conflictControl,
		);
	});

	it('reconciles a departed inline delete without showing a failure notice', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const latestControl: ChatExecutionControlState = controlWithQueue(
			{
				entries: [],
				recentlyDispatched: [
					{
						entryId: 'entry-1',
						revision: 1,
						dispatchedAt: '2026-07-16T00:00:00.000Z',
					},
				],
				pause: null,
			},
			{
				version: 2,
				updatedAt: '2026-07-16T00:00:00.000Z',
			},
		);
		mockDeleteQueuedInput.mockRejectedValueOnce(
			new ApiError(
				409,
				'This queued message has already been sent',
				'QUEUE_ENTRY_ALREADY_SENT',
				undefined,
				false,
				{
					success: false,
					error: 'This queued message has already been sent',
					errorCode: 'QUEUE_ENTRY_ALREADY_SENT',
					retryable: false,
					control: latestControl,
				},
			),
		);
		const controller = new ConversationSessionController(deps);

		await controller.deleteQueueEntryFromPanelForChat('chat-1', 'entry-1');

		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			latestControl,
		);
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it('reports an inline queue delete failure against the admitted chat', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockDeleteQueuedInput.mockRejectedValueOnce(new ApiError(500, 'Connection lost'));
		const controller = new ConversationSessionController(deps);

		await controller.deleteQueueEntryFromPanelForChat('chat-1', 'entry-1');

		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'error',
			'Failed to remove queued message: Connection lost',
		);
	});

	it('steers a rendered queue observation without touching composer turn state', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = 'draft stays here';
		const control = emptyControl();
		mockSteerQueuedEntry.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-steer',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-02T00:00:00.000Z',
			turnId: 'turn-active',
			serverInstanceId: control.serverInstanceId,
			control,
		});
		const controller = new ConversationSessionController(deps);
		const queued: QueueEntry = {
			id: 'entry-1',
			content: 'queued guidance',
			kind: 'turn',
			attachments: [],
			revision: 3,
			createdAt: '2026-08-02T00:00:00.000Z',
			updatedAt: '2026-08-02T00:00:00.000Z',
		};

		await controller.handleSteerQueuedInputForChat('chat-1', queued, 7);

		expect(mockSteerQueuedEntry).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				entryId: 'entry-1',
				expectedRevision: 3,
				expectedReorderRevision: 7,
			}),
		);
		expect(deps.composerState.inputText).toBe('draft stays here');
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		expect(deps.chatState.upsertOptimisticUserInput).not.toHaveBeenCalled();
	});

	it('applies authoritative pause and resume snapshots using the rendered pause ID', async () => {
		const { deps } = createDeps();
		const pausedControl: ChatExecutionControlState = controlWithQueue(
			{},
			{
				version: 2,
				updatedAt: '2026-07-16T00:00:00.000Z',
			},
		);
		mockPauseChatQueue.mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control: pausedControl,
		});
		mockResumeChatQueue.mockResolvedValueOnce({
			success: true,
			chatId: 'chat-1',
			control: { ...pausedControl, version: 3 },
		});
		const controller = new ConversationSessionController(deps);

		await controller.pauseQueueForChat('chat-1');
		await controller.resumeQueueForChat('chat-1', 'pause-rendered');

		expect(mockPauseChatQueue).toHaveBeenCalledWith('chat-1');
		expect(mockResumeChatQueue).toHaveBeenCalledWith('chat-1', 'pause-rendered');
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenNthCalledWith(
			1,
			'chat-1',
			pausedControl,
		);
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenNthCalledWith(
			2,
			'chat-1',
			expect.objectContaining({ version: 3 }),
		);
	});

	it('applies the latest queue snapshot before rethrowing a pause conflict', async () => {
		const { deps } = createDeps();
		const latestControl: ChatExecutionControlState = controlWithQueue(
			{},
			{
				version: 4,
				updatedAt: '2026-07-16T00:00:00.000Z',
			},
		);
		const error = new ApiError(
			409,
			'The queue pause changed before it could be resumed',
			'QUEUE_PAUSE_CHANGED',
			undefined,
			false,
			{
				success: false,
				error: 'The queue pause changed before it could be resumed',
				errorCode: 'QUEUE_PAUSE_CHANGED',
				retryable: false,
				control: latestControl,
			},
		);
		mockResumeChatQueue.mockRejectedValueOnce(error);
		const controller = new ConversationSessionController(deps);

		await expect(controller.resumeQueueForChat('chat-1', 'pause-stale')).rejects.toBe(error);

		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			latestControl,
		);
	});
});
