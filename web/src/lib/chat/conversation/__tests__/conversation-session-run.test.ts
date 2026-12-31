import {
	mockGetChatExecutionControl,
	mockRunChat,
	mockSteerChat,
	mockCreateQueuedInput,
	flushPromises,
	createRunningChat,
	emptyControl,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { getChatExecutionControl, runChat } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';

describe('ConversationSessionController', () => {
	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'dispatches a hydrated native existing chat through %s while its replacement-instance catalog is unvalidated',
		async submit => {
			const { deps } = createDeps(createRunningChat({ executorId: 'remote' }));
			deps.modelCatalog.isValidated = false;
			deps.composerState.inputText = 'Synthetic hydrated native prompt';
			mockRunChat.mockResolvedValue({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-hydrated',
				chatId: 'chat-1',
				turnId: 'turn-hydrated',
				status: 'accepted',
				acceptedAt: '2026-08-04T00:00:00.000Z',
			});
			const controller = new ConversationSessionController(deps);

			await expect(controller[submit]('chat-1')).resolves.toBe('accepted');
			expect(deps.hasExecutorSnapshot).toHaveBeenCalled();
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(mockRunChat.mock.calls[0][0]).toMatchObject({
				chatId: 'chat-1', command: 'Synthetic hydrated native prompt',
			});
		},
	);

	it('steers a hydrated native active turn while its catalog is unvalidated', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.modelCatalog.isValidated = false;
		deps.composerState.inputText = 'Synthetic hydrated steer';
		mockSteerChat.mockResolvedValue({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer',
			chatId: 'chat-1',
			turnId: 'turn-steer',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
		});
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('accepted');
		expect(mockSteerChat).toHaveBeenCalledOnce();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it('queues a hydrated native active turn while its catalog is unvalidated', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.modelCatalog.isValidated = false;
		deps.composerState.inputText = 'Synthetic hydrated queue';
		mockCreateQueuedInput.mockResolvedValue({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-queue',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
			entryId: 'entry-hydrated',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');
		expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it.each(['cold-empty', 'missing-snapshot', 'pending-switch', 'custom-provider'] as const)(
		'blocks %s submission identically through ordinary and steer-preferred dispatch',
		async scenario => {
			const custom = scenario === 'custom-provider';
			const { deps } = createDeps(createRunningChat({
				isProcessing: true,
				...(custom ? { apiProviderId: 'provider', modelEndpointId: 'endpoint' } : {}),
			}));
			deps.modelCatalog.isValidated = false;
			deps.hasExecutorSnapshot.mockReturnValue(scenario !== 'missing-snapshot');
			if (scenario === 'cold-empty') deps.modelCatalog.getAgent.mockReturnValue(null);
			if (custom) {
				deps.agentState.apiProviderId = 'provider';
				deps.agentState.modelEndpointId = 'endpoint';
			}
			deps.composerState.inputText = `Synthetic ${scenario} prompt`;
			const controller = new ConversationSessionController(deps);
			if (scenario === 'pending-switch') {
				controller.handleChatSwitchIfChanged('chat-1');
				deps.agentState.agentId = 'codex';
			}

			await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
			await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('no-op');
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		},
	);

	it('keeps an optimistic user message until the committed ledger echo arrives', async () => {
		const accepted = Promise.withResolvers<{
			success: true;
			commandType: string;
			clientRequestId: string;
			chatId: string;
			turnId: string;
			status: 'accepted';
			acceptedAt: string;
		}>();
		mockRunChat.mockReturnValueOnce(accepted.promise);
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'hello over REST';
		const controller = new ConversationSessionController(deps);

		const submit = controller.submitForChat('chat-1');
		await Promise.resolve();

		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		const optimistic = deps.chatState.optimisticUserInputs[0];
		expect(optimistic.content).toBe('hello over REST');
		expect(optimistic.clientMessageId).toEqual(expect.any(String));
		expect(deps.scrollToBottom).toHaveBeenCalledOnce();
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				clientRequestId: expect.any(String),
				clientMessageId: optimistic.clientMessageId,
				chatId: 'chat-1',
				command: 'hello over REST',
			}),
		);
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();

		accepted.resolve({
			success: true,
			commandType: 'agent-run',
			clientRequestId: mockRunChat.mock.calls[0][0].clientRequestId,
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		await expect(submit).resolves.toBe('accepted');

		expect(deps.chatState.optimisticUserInputs).toEqual([{ ...optimistic, delivery: 'delivered' }]);
		expect(deps.lifecycle.beginTurn).toHaveBeenCalledWith('chat-1');
	});

	it('blocks a second direct submission until the first admission can enter queue mode', async () => {
		const firstRequest = Promise.withResolvers<Awaited<ReturnType<typeof runChat>>>();
		const processingSnapshot = Promise.withResolvers<unknown>();
		const processingSnapshotRequested = Promise.withResolvers<void>();
		mockRunChat.mockReturnValueOnce(firstRequest.promise);
		const { deps } = createDeps();
		deps.requestProcessingSnapshot.mockImplementationOnce(() => {
			processingSnapshotRequested.resolve(undefined);
			return processingSnapshot.promise;
		});
		deps.composerState.inputText = 'first message';
		const controller = new ConversationSessionController(deps);

		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);

		deps.composerState.inputText = 'second message';
		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
		expect(mockRunChat).toHaveBeenCalledTimes(1);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('second message');

		firstRequest.resolve({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-first',
			chatId: 'chat-1',
			turnId: 'turn-first',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
		});
		await processingSnapshotRequested.promise;
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('admission');

		processingSnapshot.resolve({ outcome: 'snapshot', chats: [] });
		await expect(firstSubmission).resolves.toBe('accepted');
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);

		deps.sessions.byId['chat-1'].isProcessing = true;
		deps.sessions.byId['chat-1'].processingPhase = 'running';
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'req-second',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:01.000Z',
			entryId: 'entry-second',
			control: emptyControl(),
		});

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledTimes(1);
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', content: 'second message' }),
		);
	});

	it('claims direct admission before a pending control refresh settles', async () => {
		const controlRefresh = Promise.withResolvers<Awaited<ReturnType<typeof getChatExecutionControl>>>();
		mockGetChatExecutionControl.mockReturnValueOnce(controlRefresh.promise);
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-first',
			chatId: 'chat-1',
			turnId: 'turn-first',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 2;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitch('chat-1');
		deps.composerState.inputText = 'first message';
		deps.composerState.contentRevision = 1;

		const firstSubmission = controller.submitForChat('chat-1');
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
		expect(deps.composerState.inputText).toBe('');
		deps.composerState.inputText = 'second message';
		deps.composerState.contentRevision += 1;

		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
		controlRefresh.resolve({
			success: true,
			chatId: 'chat-1',
			control: emptyControl(),
		});
		await expect(firstSubmission).resolves.toBe('accepted');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', command: 'first message' }),
		);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
		expect(deps.composerState.inputText).toBe('second message');
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
	});

	it('uses persisted integration settings rather than resending composer overrides', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.agentState.agentSettings = {
			ownerId: 'claude',
			schemaVersion: 1,
			values: { thinkingMode: 'on' },
		};
		deps.composerState.inputText = 'hello over REST';
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				command: 'hello over REST',
			}),
		);
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('agentSettings');
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('model');
	});

	it('retains the loaded endpoint when catalog lookup is incomplete after restart', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.agentId = 'direct-openai-compatible';
		deps.agentState.model = 'integration-echo';
		deps.agentState.apiProviderId = 'provider-1';
		deps.agentState.modelEndpointId = 'endpoint-1';
		deps.agentState.modelProtocol = 'openai-compatible';
		deps.composerState.inputText = 'continue recovered chat';

		const controller = new ConversationSessionController(deps);
		expect(await controller.submitForChat('chat-1')).toBe('no-op');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('continue recovered chat');
		expect(deps.agentState.apiProviderId).toBe('provider-1');
		deps.modelCatalog.getModelForSelection.mockReturnValue({
			value: 'integration-echo',
			label: 'Synthetic',
			apiProviderId: 'provider-1',
		});
		await controller.submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('apiProviderId');
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('modelEndpointId');
		expect(deps.agentState.modelEndpointId).toBe('endpoint-1');
	});

	it.each(['untouched', 'edited then deleted'] as const)(
		'restores only an untouched draft after an explicit attachment read fails: %s', async change => {
			const { deps } = createDeps();
			const composer = new ComposerState(new ChatDraftStore(), {
				get activeChatId() { return deps.sessions.selectedChatId; },
			});
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			const text = '  original text  \n';
			const file = new File(['attachment'], 'image.png', { type: 'image/png' });
			composer.inputText = text;
			composer.images = [file];
			const chips = [{ id: '00000000-0000-4000-8000-000000000001', name: 'amp' }];
			composer.preambles = chips;
			const reading = Promise.withResolvers<FileReader>();
			const spy = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementationOnce(function (this: FileReader) {
				reading.resolve(this);
			});
			try {
				const submission = controller.submitForChat('chat-1');
				const reader = await reading.promise;
				expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
				expect(composer.inputText).toBe('');
				if (change === 'edited then deleted') {
					composer.inputText = 'replacement';
					composer.inputText = '';
				}
				deps.sessions.selectedChatId = 'chat-2';
				composer.inputText = 'other draft';
				reader.dispatchEvent(new ProgressEvent('error'));
				expect(await submission).toBe('rejected');
				const restored = composer.draftSnapshot('chat-1');
				expect(restored.text).toBe(change === 'untouched' ? text : '');
				expect(restored.preambles).toEqual(change === 'untouched' ? chips : undefined);
				expect(restored.attachments).toHaveLength(change === 'untouched' ? 1 : 0);
				if (change === 'untouched') expect(restored.attachments[0]).toBe(file);
				expect(composer.inputText).toBe('other draft');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledExactlyOnceWith(
					'chat-1', 'error', 'Failed to prepare attachments: Failed to read attachment',
				);
				expect(mockRunChat).not.toHaveBeenCalled();
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
				expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
			} finally {
				spy.mockRestore();
			}
		},
	);

	it('keeps an accepted run when its admission snapshot rejects', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'original';
		const snapshot = Promise.withResolvers<never>();
		deps.requestProcessingSnapshot.mockReturnValueOnce(snapshot.promise);
		mockRunChat.mockResolvedValueOnce({
			success: true, commandType: 'agent-run', clientRequestId: 'request', chatId: 'chat-1',
			turnId: 'turn', status: 'accepted', acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const submission = controller.submitForChat('chat-1');
		await vi.waitFor(() => expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('admission'));
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		snapshot.reject(new Error('Snapshot unavailable'));
		expect(await submission).toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(deps.composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('');
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
	});

	it('submits image attachments as native data URLs', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'describe this';
		deps.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				images: [
					{ data: 'data:text/plain;base64,aGVsbG8=', name: 'hello.txt', mimeType: 'text/plain' },
				],
			}),
		);
	});

	it('clears the optimistic user message and restores composer input on REST rejection', async () => {
		mockRunChat.mockRejectedValueOnce(new ApiError(400, 'request rejected', 'VALIDATION_FAILED'));
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'please send';
		const controller = new ConversationSessionController(deps);

		const outcome = await controller.submitForChat('chat-1');

		expect(outcome).toBe('rejected');
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Failed to send message: request rejected',
		});
		expect(deps.composerState.inputText).toBe('please send');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
		expect(deps.sessions.applyProcessingEvent).not.toHaveBeenCalledWith('chat-1', false);
	});

	it.each(['local', '22222222-2222-4222-8222-222222222222'])(
		'settles an unavailable rejection before refreshing the captured %s project',
		async (executorId) => {
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof runChat>>>();
			const refresh = Promise.withResolvers<void>();
			mockRunChat.mockReturnValueOnce(pending.promise);
			const { deps } = createDeps(createRunningChat({ executorId }));
			deps.onProjectUnavailable.mockReturnValueOnce(refresh.promise);
			deps.agentState.model = 'opus';
			deps.composerState.inputText = 'check this project';
			const submission = new ConversationSessionController(deps).submitForChat('chat-1');

			deps.sessions.byId['chat-1'] = {
				...deps.sessions.byId['chat-1'],
				projectPath: '/workspace/replacement',
			};
			pending.reject(new ApiError(409, 'Project folder unavailable', 'PROJECT_UNAVAILABLE'));
			await expect(submission).resolves.toBe('rejected');

			expect(deps.onProjectUnavailable).toHaveBeenCalledOnce();
			expect(deps.onProjectUnavailable).toHaveBeenCalledWith({
				kind: 'chat',
				executorId,
				chatId: 'chat-1',
				projectPath: '/workspace/project',
			});
			expect(deps.composerState.inputText).toBe('check this project');
			expect(deps.chatState.localNotices[0]).toMatchObject({
				noticeType: 'error',
				content: 'Failed to send message: Project folder unavailable',
			});
			refresh.resolve();
		},
	);

	it('replaces both ids after rejection and reuses the edited request after a lost reply', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);
		mockRunChat.mockRejectedValueOnce(new ApiError(400, 'Rejected'))
			.mockImplementationOnce(async () => {
				deps.chatState.getCursorForChat.mockReturnValue({ transcriptViewId: 'third', lastOrdinal: 0 });
				throw new TypeError('Lost reply');
			}).mockResolvedValueOnce({
				success: true, commandType: 'agent-run', clientRequestId: 'request', chatId: 'chat-1',
				turnId: 'turn', status: 'duplicate', acceptedAt: '2026-05-14T00:00:00.000Z',
			});
		deps.composerState.inputText = 'original';
		expect(await controller.submitForChat('chat-1')).toBe('rejected');
		deps.composerState.inputText = 'edited';
		deps.composerState.contentRevision++;
		const settings = Promise.withResolvers<boolean>();
		vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValueOnce(settings.promise);
		const edited = controller.submitForChat('chat-1');
		deps.chatState.getCursorForChat.mockReturnValue({ transcriptViewId: 'second', lastOrdinal: 0 });
		deps.composerState.inputText = 'later draft';
		deps.composerState.contentRevision++;
		settings.resolve(true);
		expect(await edited).toBe('accepted');
		expect(deps.composerState.inputText).toBe('later draft');
		const [[first], [second], [retry]] = mockRunChat.mock.calls;
		expect(second.clientRequestId).not.toBe(first.clientRequestId);
		expect(second.clientMessageId).not.toBe(first.clientMessageId);
		expect(second.command).toBe('edited');
		expect(second.transcriptViewId).toBe('generation-1');
		expect(retry).toEqual(second);
	});

	it('retries an ambiguous direct response once with the same identity', async () => {
		mockRunChat.mockRejectedValueOnce(new TypeError('connection closed')).mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-retry',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'duplicate',
			acceptedAt: '2026-07-19T00:00:00.000Z',
		});
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'send exactly once';

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledTimes(2);
		expect(mockRunChat.mock.calls[1][0]).toEqual(mockRunChat.mock.calls[0][0]);
		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it('keeps an ambiguous direct outcome optimistic without restoring the composer', async () => {
		mockRunChat.mockRejectedValue(new TypeError('connection closed'));
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'possibly delivered';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockRunChat).toHaveBeenCalledTimes(2);
		expect(mockRunChat.mock.calls[1][0]).toEqual(mockRunChat.mock.calls[0][0]);
		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		expect(deps.composerState.inputText).toBe('');
		expect(deps.sessions.applyProcessingEvent).not.toHaveBeenCalledWith('chat-1', false);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'warning',
			content:
				'Message delivery could not be confirmed. Check the conversation before sending it again.',
		});
	});

	it('restores a refused slash command without queueing it', async () => {
		mockRunChat.mockRejectedValueOnce(
			new ApiError(409, 'Another turn acquired execution first', 'SESSION_BUSY', undefined, true),
		);
		const { deps } = createDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = '/review this message';

		const outcome = await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(outcome).toBe('rejected');
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.chatState.clearOptimisticUserInput).toHaveBeenCalledOnce();
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(mockGetChatExecutionControl).toHaveBeenCalledTimes(1);
		expect(deps.conversationUi.setExecutionControlFromRefresh).toHaveBeenCalledWith(
			'chat-1',
			emptyControl(),
		);
		expect(deps.composerState.inputText).toBe('/review this message');
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
		expect(deps.sessions.applyProcessingEvent).not.toHaveBeenCalledWith('chat-1', false);
	});
});
