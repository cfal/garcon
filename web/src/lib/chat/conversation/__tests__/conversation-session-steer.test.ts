import {
	mockRunChat,
	mockForkChat,
	mockSelfHandoffRunChat,
	mockCompactChat,
	mockForkRunChat,
	mockCreateQueuedInput,
	mockSteerChat,
	flushPromises,
	createRunningChat,
	emptyControl,
	controlWithQueue,
	mountedTranscriptFixture,
	createServerEntry,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { steerChat } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { UserMessage } from '$shared/chat-types';
import { ConversationUiState } from '../conversation-ui-state.svelte.js';

describe('ConversationSessionController', () => {
	it('routes /steer through command parsing for Ctrl+Enter during a running turn', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/steer Focus on the failing assertion';
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-steer-command',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(
			deps,
		).submitComposerWithSteerPreference('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockSteerChat).toHaveBeenCalledWith(
			expect.objectContaining({ content: 'Focus on the failing assertion' }),
		);
	});

	it('restores a busy /handoff on Ctrl+Enter without steering', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/handoff Continue';
		mockSelfHandoffRunChat.mockRejectedValueOnce(
			new ApiError(409, 'Cannot hand off a chat while it is running', 'SESSION_BUSY', undefined, true),
		);
		const controller = new ConversationSessionController(deps);
		expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('rejected');
		expect(mockSelfHandoffRunChat).toHaveBeenCalledOnce();
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('/handoff Continue');
	});

	it.each([
		['conversation', '/compact keep decisions'],
		['conversation', '/fork'],
		['literal', '/fork'],
	] as const)('preserves files for %s %s', async (executionPolicy, text) => {
		for (const send of ['submitForChat', 'submitComposerWithSteerPreference'] as const) {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
			const agent = deps.modelCatalog.getAgent('codex')!;
			deps.modelCatalog.getAgent.mockReturnValue({ ...agent, executionPolicy });
			deps.composerState.inputText = text;
			const file = new File(['synthetic'], 'image.png', { type: 'image/png' });
			deps.composerState.images = [file];
			const controller = new ConversationSessionController(deps);
			expect(await controller[send]('chat-1')).toBe('rejected');
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe(text);
			expect(deps.composerState.images[0]).toBe(file);
			expect(deps.chatState.localNotices.at(-1)?.content).toContain('Remove the attachments');
			expect(mockCompactChat).not.toHaveBeenCalled();
			expect(mockForkChat).not.toHaveBeenCalled();
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		}
	});

	it('routes /compact through its command for Ctrl+Enter during a running turn', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/compact keep the decisions';
		mockCompactChat.mockResolvedValueOnce({
			success: true,
			commandType: 'compact',
			clientRequestId: 'request-compact-shortcut',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-unexpected-steer',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(
			deps,
		).submitComposerWithSteerPreference('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockCompactChat).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', instructions: 'keep the decisions' }),
		);
		expect(mockSteerChat).not.toHaveBeenCalled();
	});

	it('routes /fork through its command for Ctrl+Enter during a running turn', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.modelCatalog.supportsForkWhileRunning.mockReturnValue(true);
		deps.composerState.inputText = '/fork Continue from here';
		mockForkRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'fork-run',
			clientRequestId: 'request-fork-shortcut',
			chatId: 'child-chat',
			turnId: 'turn-child',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
			chat: createServerEntry('child-chat'),
		});
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-unexpected-steer',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(
			deps,
		).submitComposerWithSteerPreference('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockForkRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ sourceChatId: 'chat-1', command: 'Continue from here' }),
		);
		expect(mockSteerChat).not.toHaveBeenCalled();
	});

	it('still steers ordinary text for Ctrl+Enter during a running turn', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = 'Focus on the failing assertion';
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-ordinary-steer',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(
			deps,
		).submitComposerWithSteerPreference('chat-1');

		expect(outcome).toBe('accepted');
		expect(mockSteerChat).toHaveBeenCalledWith(
			expect.objectContaining({ content: 'Focus on the failing assertion' }),
		);
		expect(mockCompactChat).not.toHaveBeenCalled();
		expect(mockForkRunChat).not.toHaveBeenCalled();
	});

	it.each(['submitted', 'confirmed'] as const)('uses Ctrl+Enter preference to steer an active turn without queueing (%s)', async steerAcknowledgement => {
		const chat = createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/review the failing contract literally';
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer-hotkey',
			steerAcknowledgement,
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('accepted');
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		expect(mockSteerChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				content: '/review the failing contract literally',
			}),
		);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1', true);
	});

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'preserves literal source and bypasses controller slash commands through %s',
		async (submit) => {
			const { deps } = createDeps(
				createRunningChat({
					agentId: 'codex',
					model: 'variant',
					agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
					isProcessing: false,
				}),
			);
			deps.agentState.model = 'variant';
			deps.modelCatalog.getAgent.mockImplementation((id) =>
				id !== 'codex'
					? null
					: {
							selectionLabel: 'Model',
							inputFormatByModel: { variant: 'markdown' },
							id,
							label: 'Literal test',
							executionPolicy: 'literal',
							defaultModel: 'variant',
							supportsCompact: false,
							supportsFork: false,
							supportsForkAtMessage: false,
							supportsForkWhileRunning: false,
							supportsUpdateProjectPath: false,
							supportsSteering: false,
							supportsSingleQuery: true,
							supportsImages: false,
							fileAttachmentMimeTypes: [],
							acceptsApiProviderEndpoints: false,
							supportedProtocols: [],
							authLoginSupported: false,
							supportedPermissionModes: [],
							supportedThinkingModes: [],
							settings: [],
							defaultSettings: { ownerId: id, schemaVersion: 1, values: {} },
						},
			);
			const command = "/compact '  exact source @file  '\n ";
			deps.composerState.inputText = command;
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-literal',
				chatId: 'chat-1',
				turnId: 'literal-turn',
				status: 'accepted',
				acceptedAt: '2026-08-10T00:00:00.000Z',
			});
			const outcome = await new ConversationSessionController(deps)[submit]('chat-1');
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			expect(outcome).toBe('accepted');
			expect(mockRunChat).toHaveBeenCalledWith(
				expect.objectContaining({
					command,
					model: 'variant',
					expectedAgentId: 'codex',
					expectedAgentOwnershipEpoch: 'epoch-1',
				}),
			);
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(deps.chatState.optimisticUserInputs).toEqual([
				expect.objectContaining({
					content: command,
					contentMode: 'literal',
					contentFormat: 'markdown',
				}),
			]);
		},
	);

	it('uses normal submission for Ctrl+Enter preference while idle', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: false }));
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'start the next turn';
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-run-hotkey',
			chatId: 'chat-1',
			turnId: 'turn-2',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({ chatId: 'chat-1', command: 'start the next turn' }),
		);
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it('uses normal submission for image-only Ctrl+Enter preference while idle', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: false }));
		deps.agentState.model = 'opus';
		deps.composerState.images = [new File(['image'], 'capture.png', { type: 'image/png' })];
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-run-image-hotkey',
			chatId: 'chat-1',
			turnId: 'turn-image',
			status: 'accepted',
			acceptedAt: '2026-08-10T00:00:00.000Z',
		});

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('accepted');
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				images: [
					{
						data: 'data:image/png;base64,aW1hZ2U=',
						name: 'capture.png',
						mimeType: 'image/png',
					},
				],
			}),
		);
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it.each(['conversation', 'literal'] as const)(
		'rejects unsupported or attachment steering without clearing or queueing: %s',
		async (executionPolicy) => {
			const unsupported = createDeps(
				createRunningChat({ agentId: 'cursor', model: 'auto', isProcessing: true }),
			);
			const metadata = unsupported.deps.modelCatalog.getAgent('cursor')!;
			unsupported.deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy });
			unsupported.deps.composerState.inputText = 'keep this draft';
			const unsupportedOutcome = await new ConversationSessionController(
				unsupported.deps,
			).submitComposerWithSteerPreference('chat-1');

			expect(unsupportedOutcome).toBe('rejected');
			expect(unsupported.deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				'This agent does not support steering.',
			);
			expect(unsupported.deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();

			const attached = createDeps(
				createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true }),
			);
			attached.deps.composerState.inputText = 'keep this attached draft';
			attached.deps.composerState.images = [
				new File(['image'], 'capture.png', { type: 'image/png' }),
			];
			const attachmentOutcome = await new ConversationSessionController(
				attached.deps,
			).submitComposerWithSteerPreference('chat-1');

			expect(attachmentOutcome).toBe('rejected');
			expect(attached.deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				'Remove attachments before steering the active turn.',
			);
			expect(attached.deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		},
	);

	it('blocks Ctrl+Enter submission while an immediate handoff is in flight', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'claude' }));
		const controller = new ConversationSessionController(deps);
		controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
		deps.composerState.inputText = 'wait and delegate';

		const outcome = await controller.submitComposerWithSteerPreference('chat-1');

		expect(outcome).toBe('no-op');
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('wait and delegate');
	});

	it('restores the exact Ctrl+Enter draft after definitive steering failure', async () => {
		const { deps } = createDeps(
			createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true }),
		);
		deps.composerState.inputText = '  keep this guidance  ';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'),
		);

		const outcome = await new ConversationSessionController(deps).submitComposerWithSteerPreference(
			'chat-1',
		);

		expect(outcome).toBe('rejected');
		expect(deps.composerState.inputText).toBe('  keep this guidance  ');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
	});

	it('does not admit Ctrl+Enter steering for an empty or non-selected composer', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('no-op');
		deps.composerState.inputText = 'belongs to another chat';
		deps.sessions.selectedChatId = 'chat-2';
		await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('no-op');

		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('steers through the capability without reading or mutating a paused queue', async () => {
		const chat = createRunningChat({
			agentId: 'codex',
			model: 'gpt-5.5',
			isProcessing: true,
		});
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/steer Focus on the failing contract test';
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue({
				entries: [
					{
						id: 'future-entry',
						content: 'Run this later',
						kind: 'turn',
						attachments: [],
						revision: 1,
						createdAt: '2026-07-11T00:00:00.000Z',
						updatedAt: '2026-07-11T00:00:00.000Z',
					},
				],
				pause: {
					id: 'pause-1',
					kind: 'manual',
					pausedAt: '2026-07-11T00:00:00.000Z',
				},
			}),
		);
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-11T00:00:00.000Z',
		});

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockSteerChat).toHaveBeenCalledWith({
			clientRequestId: expect.any(String),
			clientMessageId: expect.any(String),
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			content: 'Focus on the failing contract test',
			whenTurnUnavailable: 'queue',
		});
		const steerRequest = mockSteerChat.mock.calls[0][0];
		expect(deps.chatState.optimisticUserInputs[0]).toMatchObject({
			clientMessageId: steerRequest.clientMessageId,
			content: 'Focus on the failing contract test',
			placement: 'live-tail',
		});
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		expect(deps.conversationUi.getExecutionControl).not.toHaveBeenCalled();
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
	});

	it('joins a queued reply through the submitting UI using its current control', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'claude', isProcessing: true }));
		const submittingUi = deps.conversationUi;
		const replacementUi = createDeps().deps.conversationUi;
		deps.composerState.inputText = '/steer Keep the current turn';
		const control = controlWithQueue({
			entries: [
				{
					id: 'entry-steer',
					content: 'Keep the current turn',
					kind: 'steer',
					attachments: [],
					revision: 1,
					createdAt: '2026-09-30T00:00:00.000Z',
					updatedAt: '2026-09-30T00:00:00.000Z',
				},
			],
		});
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const newer = { ...emptyControl(), version: control.version + 1 };
		submittingUi.getExecutionControl.mockReturnValue(newer);
		const submit = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.conversationUi = replacementUi;
		pending.resolve({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-09-30T00:00:00.000Z',
			delivery: 'queued',
			entryId: 'entry-steer',
			control,
		});

		expect(await submit).toBe('accepted');
		const steerRequest = mockSteerChat.mock.calls[0][0];
		expect(deps.chatState.acceptQueuedSteer).toHaveBeenCalledWith(
			'chat-1',
			{
				clientMessageId: steerRequest.clientMessageId,
				entryId: 'entry-steer',
				serverInstanceId: control.serverInstanceId,
			},
			newer,
		);
		expect(deps.chatState.clearOptimisticUserInput).not.toHaveBeenCalled();
		expect(submittingUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith('chat-1', control);
		expect(replacementUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
		expect(deps.composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
	});

	it.each(['confirmed predecessor', 'newer HTTP instance'] as const)(
		'retires an unbound steer ACK without fetching or replacing the %s',
		async (authority) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'claude', isProcessing: true }));
			const loadTranscriptSnapshot = vi.fn(async () => {});
			const { registry, cache, selected, chatId, timestamp, transcriptViewId } =
				mountedTranscriptFixture(loadTranscriptSnapshot);
			const ui = new ConversationUiState((id, control) =>
				registry.reconcileQueuedSteers(id, control),
			);
			ui.confirmExecutionControlSocketInstance('first');
			const previous = { ...emptyControl(), serverInstanceId: 'first' };
			ui.setExecutionControlFromRefresh(chatId, previous);
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
			mockSteerChat.mockReturnValueOnce(pending.promise);
			deps.composerState.inputText = '/steer guidance';
			const submit = new ConversationSessionController({
				...deps,
				chatState: selected,
				conversationUi: ui,
			}).submitForChat(chatId);
			await flushPromises();
			const current =
				authority === 'confirmed predecessor'
					? previous
					: { ...previous, serverInstanceId: 'third' };
			if (authority === 'newer HTTP instance') {
				ui.markExecutionControlSocketDisconnected();
				ui.setExecutionControlFromRefresh(chatId, current);
			}
			const control = { ...emptyControl(), serverInstanceId: 'second' };
			control.queue.entries = [
				{
					id: 'entry',
					kind: 'steer',
					content: 'guidance',
					attachments: [],
					revision: 1,
					createdAt: timestamp,
					updatedAt: timestamp,
				},
			];
			try {
				pending.resolve({
					success: true,
					commandType: 'steer',
					clientRequestId: 'request',
					chatId,
					status: 'accepted',
					acceptedAt: timestamp,
					delivery: 'queued',
					entryId: 'entry',
					control,
				});
				expect(await submit).toBe('accepted');
				expect(ui.getExecutionControl(chatId)).toEqual(current);
				expect(registry.overlayFor(chatId)?.optimisticInputs).toEqual([]);
				expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
				ui.markExecutionControlSocketDisconnected();
				ui.confirmExecutionControlSocketInstance('second');
				expect(ui.getExecutionControl(chatId)).toBeNull();
				expect(registry.overlayFor(chatId)?.optimisticInputs).toEqual([]);
				expect(cache.readAppliedCursor(chatId)?.transcriptViewId).toBe(transcriptViewId);
			} finally {
				registry.destroy();
				cache.flush();
			}
		},
	);

	it('restores untouched steering text after a definitive turn-state failure', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(
				409,
				'The active turn changed before steering could be applied',
				'STEER_TURN_CHANGED',
			),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(deps.composerState.inputText).toBe('/steer Keep the current turn');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'The active turn changed before steering could be applied.',
		});
	});

	it('uses a provider-neutral notice when a turn is not ready for steering', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'claude', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: "There isn't a turn ready for steering.",
		});
	});

	it('explains when the server has exhausted retained steering identities', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValueOnce(
			new ApiError(503, 'Steering capacity exhausted', 'STEER_CAPACITY_EXHAUSTED'),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(deps.composerState.inputText).toBe('/steer Keep the current turn');
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Steering is temporarily unavailable until the server restarts.',
		});
	});

	it('does not overwrite newer composer text after a definitive steering failure', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'newer draft';
		deps.composerState.contentRevision += 1;
		pending.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));

		await submission;

		expect(deps.composerState.inputText).toBe('newer draft');
		expect(deps.composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not restore an older failed steer after a newer steer succeeds', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const first = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(first.promise).mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'request-second',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-11T00:00:00.000Z',
		});
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/steer first';
		const firstSubmission = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = '/steer second';
		await controller.submitForChat('chat-1');
		first.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));
		await firstSubmission;

		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not restore steering after the user types and deletes newer text', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.inputText = '/steer first';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'new text';
		deps.composerState.contentRevision += 1;
		deps.composerState.inputText = '';
		deps.composerState.contentRevision += 1;
		pending.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));

		await submission;

		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).toHaveReturnedWith(false);
	});

	it('does not append a failed steer notice to a newly selected chat', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
		deps.composerState.inputText = '/steer first';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockReturnValueOnce(pending.promise);
		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		await flushPromises();
		deps.sessions.selectedChatId = 'chat-2';
		pending.reject(new ApiError(409, 'No active turn', 'STEER_TURN_UNAVAILABLE'));

		await submission;

		expect(deps.chatState.appendLocalNoticeForChat.mock.calls.map(([chatId]) => chatId)).toEqual(['chat-1']);
	});

	it('keeps ambiguous steering optimistic without restoring the composer', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
		deps.composerState.inputText = '/steer Keep the current turn';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockSteerChat.mockRejectedValue(
			new ApiError(500, 'Steering delivery could not be confirmed', 'STEER_OUTCOME_UNKNOWN'),
		);

		await new ConversationSessionController(deps).submitForChat('chat-1');

		expect(mockSteerChat).toHaveBeenCalledTimes(2);
		expect(deps.composerState.inputText).toBe('');
		expect(deps.composerState.restoreDraftIfRevision).not.toHaveBeenCalled();
		expect(deps.chatState.optimisticUserInputs).toHaveLength(1);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Steering could not be confirmed. Check the conversation before sending it again.',
		});
	});

	it.each([false, true])(
		'anchors an unconfirmed steer without resurrecting an applied echo (echo: %s)',
		async (echo) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
			const { cache, registry, panel, selected, timestamp, output } = mountedTranscriptFixture();
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
			mockSteerChat.mockImplementation(() => pending.promise);
			deps.composerState.inputText = '/steer guidance';
			const submit = new ConversationSessionController({
				...deps,
				chatState: selected,
			}).submitForChat('chat-1');
			await flushPromises();
			const id = registry.overlayFor('chat-1')!.optimisticInputs[0]!.clientMessageId;
			try {
				registry.applyCommittedBatch({
					chatId: 'chat-1',
					transcriptViewId: 'generation-1',
					firstOrdinal: 2,
					lastOrdinal: 2,
					messages: [
						echo
							? {
									ordinal: 2,
									message: new UserMessage(timestamp, 'guidance', undefined, {
										clientMessageId: id,
									}),
								}
							: output(2),
					],
					resendCandidates: [],
					noticeRevision: 0,
				});
				pending.reject(new ApiError(500, 'unconfirmed', 'STEER_OUTCOME_UNKNOWN'));
				await submit;
				registry.applyCommittedBatch({
					chatId: 'chat-1',
					transcriptViewId: 'generation-1',
					firstOrdinal: 3,
					lastOrdinal: 3,
					messages: [output(3)],
					resendCandidates: [],
					noticeRevision: 0,
				});
				expect(
					panel.transcript.visibleRows.filter((row) => row.kind === 'message').map((row) => row.id),
				).toEqual([
					'generation-1:1',
					...(echo ? [] : [`optimistic:${id}`]),
					'generation-1:2',
					'generation-1:3',
				]);
				expect(registry.overlayFor('chat-1')!.optimisticInputs).toHaveLength(echo ? 0 : 1);
			} finally {
				registry.destroy();
				cache.flush();
			}
		},
	);

	it.each([
		{ replyOrder: 'before', outcome: 'accepted' },
		{ replyOrder: 'after', outcome: 'accepted' },
		{ replyOrder: 'before', outcome: 'unknown' },
		{ replyOrder: 'after', outcome: 'unknown' },
	] as const)(
		'retires a buffered echo before an $outcome reply $replyOrder snapshot recovery',
		async ({ replyOrder, outcome }) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', isProcessing: true }));
			const loadTranscriptSnapshot = vi.fn(async () => {});
			const { chatId, transcriptViewId, timestamp, output, cache, registry, panel, selected } =
				mountedTranscriptFixture(loadTranscriptSnapshot);
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof steerChat>>>();
			mockSteerChat.mockImplementation(() => pending.promise);
			deps.composerState.inputText = '/steer guidance';
			const submit = new ConversationSessionController({
				...deps,
				chatState: selected,
			}).submitForChat(chatId);
			await flushPromises();
			const id = registry.overlayFor(chatId)!.optimisticInputs[0]!.clientMessageId;
			const acknowledge = async () => {
				if (outcome === 'accepted') {
					pending.resolve({
						success: true,
						commandType: 'steer',
						clientRequestId: 'request',
						chatId,
						turnId: 'turn',
						status: 'accepted',
						acceptedAt: timestamp,
					});
				} else {
					pending.reject(new ApiError(500, 'Unconfirmed', 'STEER_OUTCOME_UNKNOWN'));
				}
				await submit;
			};
			try {
				selected.applyMessages(chatId, transcriptViewId, [output(2)], 2, 2);
				const replay = registry.beginReconnectReplay(chatId, transcriptViewId);
				selected.applyMessages(
					chatId,
					transcriptViewId,
					[
						{
							ordinal: 3,
							message: new UserMessage(timestamp, 'guidance', undefined, { clientMessageId: id }),
						},
					],
					3,
					3,
				);
				expect(registry.overlayFor(chatId)!.optimisticInputs).toEqual([]);
				expect(cache.readAppliedCursor(chatId)).toMatchObject({ lastOrdinal: 2, stale: false });
				registry.abortReconnectReplay(replay, chatId);
				if (replyOrder === 'before') await acknowledge();
				cache.replace(chatId, transcriptViewId, [output(200)], 200, 200);
				panel.transcript.clearMessages();
				expect(panel.transcript.installCachedSnapshot(chatId)).toBe('applied');
				if (replyOrder === 'after') await acknowledge();
				expect(
					panel.transcript.visibleRows.filter((row) => row.kind === 'message').at(-1),
				).toMatchObject({ id: `${transcriptViewId}:200` });
				expect(registry.overlayFor(chatId)!.optimisticInputs).toEqual([]);
				expect(loadTranscriptSnapshot).not.toHaveBeenCalled();
			} finally {
				pending.reject(new ApiError(500, 'Unconfirmed', 'STEER_OUTCOME_UNKNOWN'));
				await submit;
				registry.destroy();
				cache.flush();
			}
		},
	);

	it('rejects steer without guidance but lets the endpoint decide stale processing state', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/steer';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'Add guidance after /steer.',
		);

		deps.composerState.inputText = '/steer Continue now';
		mockSteerChat.mockResolvedValueOnce({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-steer',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-07-11T00:00:00.000Z',
		});
		await controller.submitForChat('chat-1');
		expect(mockSteerChat).toHaveBeenCalledOnce();
	});
});
