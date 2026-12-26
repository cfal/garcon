import {
	mockForkChat,
	mockForkRunChat,
	mockRunChat,
	mockStartChat,
	mockCreateQueuedInput,
	mockSteerChat,
	mockScheduleChatPrompt,
	createRunningChat,
	createDraftStartup,
	createServerEntry,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { startChat } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { AssistantMessage } from '$shared/chat-types';
import { trackScriptPolicyWrite } from '../script-policy-write-barrier.js';
import { OverlayBackedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';

describe('ConversationSessionController', () => {
	it.each(['/rename Synthetic title', '/in 1h'])('clears only the notices that were shown when %s was sent', async (text) => {
		const { deps } = createDeps(createRunningChat());
		const controller = new ConversationSessionController(deps);
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		deps.chatState.appendLocalNoticeForChat('chat-1', 'error', 'earlier failure');
		deps.composerState.inputText = text;
		const submission = controller.submitForChat('chat-1');
		deps.chatState.appendLocalNoticeForChat('chat-1', 'error', 'arrived while waiting');
		policyWrite.resolve();
		await submission;
		expect(deps.chatState.localNotices.map((notice) => notice.content)).toEqual([
			'arrived while waiting',
			...(text.startsWith('/in') ? ['Enter the prompt to schedule after the duration.'] : []),
		]);
	});

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'preserves source without interpreting controls while policy is unknown through %s',
		async (submit) => {
			const { deps } = createDeps();
			deps.modelCatalog.getAgent.mockReturnValue(null);
			deps.canSubmitToExecutor.mockReturnValue(false);
			const source = '/rename not-a-title  \n';
			deps.composerState.inputText = source;
			const controller = new ConversationSessionController(deps);
			expect(await controller[submit]('chat-1')).toBe('no-op');
			expect(deps.sessions.renameChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe(source);
			expect(mockRunChat).not.toHaveBeenCalled();
		},
	);

	it.each(
		(['conversation', 'literal'] as const).flatMap((executionPolicy) =>
			(['submitForChat', 'submitComposerWithSteerPreference'] as const).map((submit) => ({
				executionPolicy,
				submit,
			})),
		),
	)(
		'keeps $executionPolicy controller commands available without executor admission through $submit',
		async ({ submit, executionPolicy }) => {
			const { deps } = createDeps(
				createRunningChat({
					executorId: '22222222-2222-4222-8222-222222222222',
					isProcessing: true,
				}),
			);
			deps.canSubmitToExecutor.mockReturnValue(false);
			const metadata = deps.modelCatalog.getAgent('claude');
			if (!metadata) throw new Error('Missing fixture metadata');
			deps.modelCatalog.getAgent.mockImplementation((id) => ({ ...metadata, id, executionPolicy }));
			mockScheduleChatPrompt.mockResolvedValue({
				success: true,
				scheduledPrompt: {
					id: 'prompt-in',
					enabled: true,
					schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
					target: { type: 'existing-chat', chatId: 'chat-1', busyBehavior: 'skip' },
					prompt: 'Synthetic follow-up',
					createdAt: '2029-01-01T00:00:00.000Z',
					updatedAt: '2029-01-01T00:00:00.000Z',
				},
				snapshot: { revision: 1, prompts: [], runLog: [] },
			});
			const controller = new ConversationSessionController(deps);
			for (const text of [
				'/rename Synthetic title',
				'/move top',
				'/tag add urgent',
				'/in 1h Synthetic follow-up',
			]) {
				deps.composerState.inputText = text;
				expect(await controller[submit]('chat-1')).toBe('accepted');
			}
			expect(deps.sessions.renameChat).toHaveBeenCalledWith('chat-1', 'Synthetic title');
			expect(deps.moveChatToBoundary).toHaveBeenCalledWith('chat-1', 'top');
			expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
				chatId: 'chat-1',
				addTags: ['urgent'],
			});
			expect(mockScheduleChatPrompt).toHaveBeenCalledWith({
				chatId: 'chat-1',
				duration: '1h',
				prompt: 'Synthetic follow-up',
				...(executionPolicy === 'literal'
					? {
							expectedSelection: {
								agentId: deps.agentState.agentId,
								agentOwnershipEpoch: deps.sessions.byId['chat-1'].agentOwnershipEpoch,
								model: deps.agentState.model,
							},
						}
					: {}),
			});
			const executionCommands = [
				'Ordinary prompt',
				'/compact',
				'/fork with a body',
				'/steer guidance',
				'/rename-agent',
			];
			if (executionPolicy === 'conversation') executionCommands.push('/fork');
			for (const text of executionCommands) {
				deps.composerState.inputText = text;
				expect(await controller[submit]('chat-1')).toBe('no-op');
				expect(deps.composerState.inputText).toBe(text);
			}
			expect(mockForkChat).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		},
	);

	it('captures the displayed literal mode and preserves the draft when scheduling rejects it', async () => {
		const { deps } = createDeps();
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		deps.agentState.model = 'pending-selection';
		deps.composerState.inputText = '/in 1h touch synthetic-file';
		mockScheduleChatPrompt.mockRejectedValueOnce(
			new ApiError(409, 'Execution selection changed', 'SCHEDULED_PROMPT_SELECTION_CHANGED'),
		);

		expect(await controller.submitForChat('chat-1')).toBe('rejected');
		expect(mockScheduleChatPrompt).toHaveBeenCalledWith(
			expect.objectContaining({
				expectedSelection: expect.objectContaining({ model: 'pending-selection' }),
			}),
		);
		expect(deps.composerState.inputText).toBe('/in 1h touch synthetic-file');
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('renames the current chat without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = '/rename Migration plan';
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(deps.sessions.renameChat).toHaveBeenCalledWith('chat-1', 'Migration plan');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
	});

	it('moves the current chat in Manual order without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = '/move top';
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');

		expect(deps.moveChatToBoundary).toHaveBeenCalledWith('chat-1', 'top');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
	});

	it('updates current-chat tags without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ tags: ['existing'] }));
		deps.composerState.inputText = '/tag add existing urgent';
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');

		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: 'chat-1',
			addTags: ['existing', 'urgent'],
		});
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
	});

	it('updates tags on an idle draft without starting an agent turn', async () => {
		const { deps } = createDeps(createRunningChat({ status: 'draft', orderGroup: null }));
		deps.composerState.inputText = '/tag add urgent';
		const controller = new ConversationSessionController(deps);

		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');

		expect(deps.sessions.applyChatTagDelta).toHaveBeenCalledWith({
			chatId: 'chat-1',
			addTags: ['urgent'],
		});
		expect(mockStartChat).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('does not accept a tag mutation while a draft start is in flight', async () => {
		const { deps } = createDeps(createRunningChat({ status: 'draft', orderGroup: null }));
		deps.sessions.startupByChatId = { 'chat-1': createDraftStartup() };
		const request = Promise.withResolvers<Awaited<ReturnType<typeof startChat>>>();
		mockStartChat.mockReturnValueOnce(request.promise);
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'Synthetic initial prompt';
		const pending = controller.submitForChat('chat-1');
		deps.composerState.inputText = '/tag add urgent';

		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');

		expect(deps.sessions.applyChatTagDelta).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
		expect(mockStartChat).toHaveBeenCalledOnce();
		request.reject(new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'));
		await pending;
	});

	it('rejects rename commands without a title, on drafts, or with attachments', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/rename';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'Enter a title after /rename.',
		);

		deps.sessions.byId['chat-1'].status = 'draft';
		deps.composerState.inputText = '/rename Draft title';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'Start this chat before renaming it.',
		);

		deps.sessions.byId['chat-1'].status = 'running';
		deps.composerState.images = [new File(['image'], 'test.png', { type: 'image/png' })];
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			'Rename commands are text-only. Remove the attachments and try again.',
		);
		expect(deps.sessions.renameChat).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});

	it('creates a one-off scheduled prompt for /in without sending or queueing the command', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.composerState.inputText = '/in 2h30m Continue the migration';
		mockScheduleChatPrompt.mockResolvedValue({
			success: true,
			scheduledPrompt: {
				id: 'prompt-in',
				enabled: true,
				schedule: { type: 'once', nextRunAt: '2030-01-01T09:00:00.000Z' },
				target: { type: 'existing-chat', chatId: 'chat-1', busyBehavior: 'skip' },
				prompt: 'Continue the migration',
				createdAt: '2029-01-01T00:00:00.000Z',
				updatedAt: '2029-01-01T00:00:00.000Z',
			},
			snapshot: { revision: 1, prompts: [], runLog: [] },
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('chat-1');

		expect(mockScheduleChatPrompt).toHaveBeenCalledWith({
			chatId: 'chat-1',
			duration: '2h30m',
			prompt: 'Continue the migration',
		});
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'chat-1',
			'info',
			expect.stringContaining('Prompt scheduled for'),
		);
		expect(deps.scrollToBottom).toHaveBeenCalled();
	});

	it('rejects invalid /in input, draft chats, and attachments without an API call', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		deps.composerState.inputText = '/in 2m10s Continue';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('Seconds and milliseconds'),
		);

		deps.composerState.inputText = '/in 1m /compact';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('slash command'),
		);

		deps.sessions.byId['chat-1'].status = 'draft';
		deps.composerState.inputText = '/in 1m Continue';
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('Start this chat'),
		);

		deps.sessions.byId['chat-1'].status = 'running';
		deps.composerState.images = [new File(['image'], 'test.png', { type: 'image/png' })];
		await controller.submitForChat('chat-1');
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenLastCalledWith(
			'chat-1',
			'error',
			expect.stringContaining('text-only'),
		);
		expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('submits /fork with a message as a fork-run request and clears the status notice on settle', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		deps.ws.sendMessage = vi.fn(() => true);
		mockForkRunChat.mockResolvedValue({
			success: true,
			commandType: 'fork-run',
			clientRequestId: 'req-1',
			chatId: '456',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-03-27T08:00:00.000Z',
			chat: createServerEntry('456'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'123',
			'progress',
			'Forking chat...',
		);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('123', 1);
		expect(deps.chatState.localNotices).toEqual([]);
		expect(deps.chatState.isUserScrolledUp).toBe(false);
		expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledWith('123');

		expect(deps.ws.sendMessage).not.toHaveBeenCalled();
		expect(mockForkRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				sourceChatId: '123',
				command: 'continue from here',
				expectedSource: expect.objectContaining({
					permissionMode: 'default',
					model: 'sonnet',
					transcriptViewId: 'generation-1',
				}),
				chatId: expect.stringMatching(/^\d+$/),
				clientRequestId: expect.any(String),
				clientMessageId: expect.any(String),
			}),
		);
	});

	it.each(['conversation', 'literal'] as const)(
		'submits bare /fork through the fork API for %s input without sending fork-run',
		async (executionPolicy) => {
			const chat = createRunningChat({ id: '123' });
			const { deps } = createDeps(chat);
			const metadata = deps.modelCatalog.getAgent(chat.agentId);
			if (!metadata) throw new Error('Missing fixture metadata');
			deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy });
			deps.canSubmitToExecutor.mockReturnValue(executionPolicy !== 'literal');
			deps.composerState.inputText = '/fork';
			deps.ws.sendMessage = vi.fn(() => true);
			mockForkChat.mockResolvedValue({
				success: true,
				chat: createServerEntry('456'),
			});
			const controller = new ConversationSessionController(deps);

			await controller.submitForChat('123');

			expect(deps.ws.sendMessage).not.toHaveBeenCalled();
			expect(mockForkChat).toHaveBeenCalledWith({
				sourceChatId: '123',
				chatId: expect.stringMatching(/^\d+$/),
				clientRequestId: expect.any(String),
			});
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'123',
				'progress',
				'Forking chat...',
			);
			expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('123', 1);
			expect(deps.chatState.localNotices).toEqual([]);
			expect(deps.sessions.upsertServerChat).toHaveBeenCalledWith(createServerEntry('456'));
			expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('456', '123');
			expect(deps.navigation.navigateToChat).not.toHaveBeenCalled();
			expect(mockForkRunChat).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
		},
	);

	it('rejects bare literal fork attachments without creating a fork or losing the draft', async () => {
		const { deps } = createDeps();
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		deps.composerState.inputText = '/fork';
		deps.composerState.images = [new File(['synthetic'], 'note.txt', { type: 'text/plain' })];
		const controller = new ConversationSessionController(deps);
		expect(await controller.submitForChat('chat-1')).toBe('rejected');
		expect(mockForkChat).not.toHaveBeenCalled();
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('/fork');
		expect(deps.composerState.images).toHaveLength(1);
	});

	it('keeps the fork failure notice while clearing the progress notice', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		mockForkRunChat.mockRejectedValueOnce(
			new ApiError(409, 'Chat is running', 'CHAT_RUNNING', undefined, true),
		);
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(deps.chatState.localNotices).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to fork chat: Chat is running',
			}),
		]);
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledWith('123', 1);
	});

	it('rejects /fork when agent does not support fork', async () => {
		const chat = createRunningChat({ id: '123', agentId: 'opencode' });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		deps.modelCatalog.supportsFork = vi.fn(() => false);
		mockRunChat.mockResolvedValue({
			success: true,
			commandType: 'run',
			clientRequestId: 'req-1',
			turnId: 'turn-1',
			chatId: '123',
			status: 'accepted',
			acceptedAt: '2026-03-27T08:00:00.000Z',
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(mockForkChat).not.toHaveBeenCalled();
		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				command: '/fork continue from here',
			}),
		);
	});

	it('rejects /fork while processing', async () => {
		const chat = createRunningChat({ id: '123', isProcessing: true });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = '/fork continue from here';
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('123');

		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(mockForkChat).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toHaveLength(1);
		expect(deps.chatState.localNotices[0]).toMatchObject({
			noticeType: 'error',
			content: 'Cannot fork while chat is processing',
		});
	});

	it('submits in-chat fork actions with the clicked message ordinal', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.chatState.entries = [
			{
				ordinal: 9,
				message: new AssistantMessage('2026-07-17T00:00:00.000Z', 'Fork here'),
			},
		];
		mockForkChat.mockResolvedValue({
			success: true,
			chat: createServerEntry('456'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.forkChat('123', 9);

		expect(mockForkChat).toHaveBeenCalledWith({
			sourceChatId: '123',
			chatId: expect.stringMatching(/^\d+$/),
			upToOrdinal: 9,
			transcriptViewId: 'generation-1',
			clientRequestId: expect.any(String),
		});
		expect(deps.navigation.openForkedChat).toHaveBeenCalledWith('456', '123');
	});

	it('submits in-chat fork actions from the clicked panel transcript', async () => {
		const chat = createRunningChat({ id: '123' });
		const { deps } = createDeps(chat);
		deps.chatState.entries = [
			{
				ordinal: 9,
				message: new AssistantMessage('2026-07-17T00:00:00.000Z', 'Selected panel'),
			},
		];
		const panelTranscript = new OverlayBackedTranscript();
		panelTranscript.activeChatId = '123';
		panelTranscript.transcriptViewId = 'generation-panel';
		panelTranscript.lastOrdinal = 4;
		panelTranscript.entries = [
			{
				ordinal: 4,
				message: new AssistantMessage('2026-07-17T00:00:00.000Z', 'Clicked panel'),
			},
		];
		mockForkChat.mockResolvedValue({
			success: true,
			chat: createServerEntry('456'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.forkChat('123', 4, panelTranscript);

		expect(mockForkChat).toHaveBeenCalledWith({
			sourceChatId: '123',
			chatId: expect.stringMatching(/^\d+$/),
			upToOrdinal: 4,
			transcriptViewId: 'generation-panel',
			clientRequestId: expect.any(String),
		});
	});
});
