import {
	mockRunChat,
	mockStartChat,
	mockCreateQueuedInput,
	mockScheduleChatPrompt,
	flushPromises,
	createRunningChat,
	createDraftStartup,
	createServerEntry,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { startChat } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { ExitPlanModeToolUseMessage } from '$shared/chat-types';
import type { PendingPermissionRequest } from '$lib/types/chat';
import { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
import * as m from '$lib/paraglide/messages.js';

describe('ConversationSessionController', () => {
	it('keeps native draft routing authoritative over active endpoint state', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			agentId: 'codex',
			model: 'gpt-5.6-sol',
			apiProviderId: 'stale-projection-provider',
			modelEndpointId: 'stale-projection-endpoint',
			modelProtocol: 'anthropic-messages',
			agentSettings: { ownerId: 'codex', schemaVersion: 1, values: { reasoningEffort: 'high' } },
		});
		const { deps } = createDeps(draft);
		deps.sessions.isDraft = vi.fn(() => true);
		deps.agentState.agentId = 'direct-anthropic-compatible';
		deps.agentState.model = 'claude-sonnet-4-5';
		deps.agentState.apiProviderId = 'anthropic-provider';
		deps.agentState.modelEndpointId = 'anthropic-messages-endpoint';
		deps.agentState.modelProtocol = 'anthropic-messages';
		deps.agentState.agentSettings = {
			ownerId: 'direct-anthropic-compatible',
			schemaVersion: 1,
			values: { thinkingMode: 'auto' },
		};
		deps.sessions.startupByChatId = {
			'draft-1': createDraftStartup({
				agentId: 'codex',
				model: 'gpt-5.6-sol',
				thinkingMode: 'high',
				agentSettings: {
					ownerId: 'codex',
					schemaVersion: 1,
					values: { reasoningEffort: 'high' },
				},
				firstMessage: 'start from draft',
				tags: ['draft'],
				chatScriptPermissions: { rules: { read_chats: 'deny' } },
			}),
		};
		deps.composerState.inputText = 'start from draft';
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-1',
			chatId: 'draft-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});
		const controller = new ConversationSessionController(deps);

		await controller.submitForChat('draft-1');

		expect(mockStartChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'draft-1',
				agentId: 'codex',
				projectPath: '/workspace/project',
				model: 'gpt-5.6-sol',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				permissionMode: 'default',
				thinkingMode: 'high',
				command: 'start from draft',
				tags: ['draft'],
				chatScriptPermissions: { rules: { read_chats: 'deny' } },
				agentSettings: expect.objectContaining({
					ownerId: 'codex',
					values: { reasoningEffort: 'high' },
				}),
			}),
		);
		const startPayload = mockStartChat.mock.calls[0][0];
		expect(startPayload).not.toHaveProperty('options');
		expect(startPayload.images).toBeUndefined();
	});

	it('keeps app-looking literal automatic startup text as provider input', async () => {
		const chat = createRunningChat({ id: 'draft-1', status: 'draft' });
		const { deps } = createDeps(chat);
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		const source = '/in 1h synthetic startup text  \n';
		deps.sessions.startupByChatId = { 'draft-1': createDraftStartup({ firstMessage: source }) };
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-start',
			chatId: 'draft-1',
			turnId: 'turn-start',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('draft-1');
		await vi.waitFor(() =>
			expect(mockStartChat).toHaveBeenCalledWith(expect.objectContaining({ command: source })),
		);
		expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
	});

	it.each(['attachment-read', 'start-request'])(
		'does not recover or redispatch its own pending automatic start during %s',
		async (phase) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const draft = createRunningChat({ id: 'draft-1', status: 'draft', executorId });
			const { deps } = createDeps(draft);
			const drafts = new ChatDraftStore();
			const composer = new ComposerState(drafts, {
				get activeChatId() {
					return deps.sessions.selectedChatId;
				},
			});
			const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
			deps.sessions.startupByChatId = {
				'draft-1': createDraftStartup({
					executorId,
					firstMessage: 'Synthetic initial prompt',
					initialImages: [attachment],
				}),
			};
			deps.sessions.applyStartEntry.mockImplementation(() => {
				deps.sessions.byId[draft.id] = createRunningChat({
					id: draft.id,
					executorId,
					isProcessing: true,
				});
				deps.sessions.selectedChat = deps.sessions.byId[draft.id];
				deps.sessions.startupByChatId = {};
			});
			const request = Promise.withResolvers<Awaited<ReturnType<typeof startChat>>>();
			const requested = Promise.withResolvers<void>();
			mockStartChat.mockImplementationOnce(() => {
				requested.resolve();
				return request.promise;
			});
			const reading = Promise.withResolvers<FileReader>();
			const readAsDataURL = FileReader.prototype.readAsDataURL;
			const read = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementationOnce(function (
				this: FileReader,
			) {
				reading.resolve(this);
			});
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			try {
				controller.handleChatSwitchIfChanged(draft.id);
				const reader = await reading.promise;
				if (phase === 'start-request') {
					readAsDataURL.call(reader, attachment);
					await requested.promise;
				}
				expect(controller.isDirectAdmissionPending(draft.id)).toBe(true);
				const other = createRunningChat({ id: 'other-chat' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitchIfChanged(other.id);
				deps.canSubmitToExecutor.mockReturnValue(false);
				deps.sessions.selectedChatId = draft.id;
				deps.sessions.selectedChat = draft;
				controller.handleChatSwitchIfChanged(draft.id);
				await flushPromises();

				expect(composer.draftSnapshot(draft.id)).toMatchObject({ text: '', attachments: [] });
				expect(deps.sessions.patchDraftStartup).toHaveBeenCalledExactlyOnceWith(draft.id, {
					firstMessage: '',
					initialImages: [],
				});
				expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
				expect(controller.isDirectAdmissionPending(draft.id)).toBe(true);
				deps.canSubmitToExecutor.mockReturnValue(true);
				if (phase === 'attachment-read') readAsDataURL.call(reader, attachment);
				await requested.promise;
				request.resolve({
					success: true,
					commandType: 'chat-start',
					clientRequestId: 'req-1',
					chatId: draft.id,
					turnId: 'turn-1',
					status: 'accepted',
					acceptedAt: '2026-05-14T00:00:00.000Z',
					chat: createServerEntry(draft.id),
				});
				await vi.waitFor(() => expect(controller.isDirectAdmissionPending(draft.id)).toBe(false));
				expect(deps.sessions.applyStartEntry).toHaveBeenCalledOnce();
				expect(composer.draftSnapshot(draft.id)).toMatchObject({ text: '', attachments: [] });
				expect(mockStartChat).toHaveBeenCalledOnce();
				expect(mockRunChat).not.toHaveBeenCalled();
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			} finally {
				read.mockRestore();
				drafts.destroy();
			}
		},
	);

	it.each(['selected', 'background', 'edited'])(
		'keeps a blocked automatic start in its %s composer without redispatch',
		async (scenario) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const { deps } = createDeps(
				createRunningChat({ id: 'draft-1', status: 'draft', executorId }),
			);
			const drafts = new ChatDraftStore();
			const composer = new ComposerState(drafts, {
				get activeChatId() {
					return deps.sessions.selectedChatId;
				},
			});
			const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
			deps.sessions.startupByChatId = {
				'draft-1': createDraftStartup({
					executorId,
					firstMessage: 'Synthetic initial prompt',
					initialImages: [attachment],
				}),
			};
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			controller.handleChatSwitch('draft-1');
			deps.canSubmitToExecutor.mockImplementation((id) => id !== executorId);
			if (scenario === 'background') {
				const other = createRunningChat({ id: 'other-chat' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitch(other.id);
				composer.inputText = 'Unrelated draft';
			} else if (scenario === 'edited') {
				composer.inputText = 'Concurrent edit';
				composer.images = [attachment];
			}
			await flushPromises();

			const expectedText =
				scenario === 'edited'
					? 'Synthetic initial prompt\n\nConcurrent edit'
					: 'Synthetic initial prompt';
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(composer.draftSnapshot('draft-1')).toMatchObject({
				text: expectedText,
				attachments: [attachment],
			});
			expect(deps.sessions.patchDraftStartup).toHaveBeenCalledWith('draft-1', {
				firstMessage: '',
				initialImages: [],
			});
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'draft-1',
				'error',
				m.chat_notice_failed_start_chat({ detail: m.chat_notice_executor_or_catalog_unavailable() }),
			);
			if (scenario === 'background') expect(composer.inputText).toBe('Unrelated draft');

			deps.canSubmitToExecutor.mockReturnValue(true);
			deps.sessions.selectedChatId = 'draft-1';
			deps.sessions.selectedChat = deps.sessions.byId['draft-1']!;
			controller.handleChatSwitch('draft-1');
			await flushPromises();
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(composer.inputText).toBe(expectedText);
			mockStartChat.mockResolvedValueOnce({
				success: true,
				commandType: 'chat-start',
				clientRequestId: 'req-1',
				chatId: 'draft-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
				chat: createServerEntry('draft-1'),
			});
			await expect(controller.submitForChat('draft-1')).resolves.toBe('accepted');
			expect(mockStartChat).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({
					chatId: 'draft-1',
					executorId,
					command: expectedText,
					images: [expect.objectContaining({ name: 'context.txt' })],
				}),
			);
			expect(composer.inputText).toBe('');
			drafts.destroy();
		},
	);

	it.each([
		'/rename Synthetic title',
		'/move top',
		'/tag add urgent',
		'/in 1h Synthetic follow-up',
	])(
		'recovers a blocked automatic start beginning with %s without retrying it',
		async (firstMessage) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const { deps } = createDeps(
				createRunningChat({ id: 'draft-1', status: 'draft', executorId }),
			);
			const drafts = new ChatDraftStore();
			const composer = new ComposerState(drafts, {
				get activeChatId() {
					return deps.sessions.selectedChatId;
				},
			});
			const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
			deps.sessions.startupByChatId = {
				'draft-1': createDraftStartup({ executorId, firstMessage, initialImages: [attachment] }),
			};
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			controller.handleChatSwitch('draft-1');
			deps.canSubmitToExecutor.mockReturnValue(false);
			await flushPromises();
			expect(composer.draftSnapshot('draft-1')).toMatchObject({
				text: firstMessage,
				attachments: [attachment],
			});
			expect(deps.sessions.patchDraftStartup).toHaveBeenCalledExactlyOnceWith('draft-1', {
				firstMessage: '',
				initialImages: [],
			});
			controller.handleChatSwitch(null);
			controller.handleChatSwitch('draft-1');
			await flushPromises();
			expect(deps.sessions.patchDraftStartup).toHaveBeenCalledTimes(1);
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(deps.sessions.renameChat).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'draft-1',
				'error',
				m.chat_notice_failed_start_chat({ detail: m.chat_notice_executor_or_catalog_unavailable() }),
			);
			drafts.destroy();
		},
	);

	it.each([
		'attachment-selected',
		'attachment-background',
		'rejection-selected',
		'rejection-background',
		'rejection-retained-selected',
		'rejection-retained-background',
		'unknown-selected',
		'unknown-background',
	])('recovers only definitive automatic-start failures: %s', async (scenario) => {
		const draft = createRunningChat({ id: 'draft-1', status: 'draft' });
		const { deps } = createDeps(draft);
		const drafts = new ChatDraftStore();
		const composer = new ComposerState(drafts, {
			get activeChatId() {
				return deps.sessions.selectedChatId;
			},
		});
		const attachment = new File(['Synthetic attachment'], 'context.txt', { type: 'text/plain' });
		const newerAttachment = new File(['New attachment'], 'new.txt', { type: 'text/plain' });
		deps.sessions.startupByChatId = {
			[draft.id]: createDraftStartup({
				firstMessage: 'Initial prompt',
				initialImages: [attachment],
			}),
		};
		const request = Promise.withResolvers<Awaited<ReturnType<typeof startChat>>>();
		mockStartChat.mockImplementation(() => request.promise);
		const reading = Promise.withResolvers<FileReader>();
		const originalRead = FileReader.prototype.readAsDataURL;
		const read = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementationOnce(function (
			this: FileReader,
		) {
			reading.resolve(this);
		});
		const controller = new ConversationSessionController({ ...deps, composerState: composer });
		try {
			controller.handleChatSwitch(draft.id);
			const reader = await reading.promise;
			const newerText = scenario.includes('retained')
				? 'Initial prompt with more detail'
				: 'Newer edit';
			composer.inputText = newerText;
			composer.images = [attachment, newerAttachment];
			const background = scenario.endsWith('background');
			if (background) {
				const other = createRunningChat({ id: 'other-chat' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitch(other.id);
				composer.inputText = 'Unrelated input';
			}
			if (scenario.startsWith('attachment')) reader.dispatchEvent(new ProgressEvent('error'));
			else {
				originalRead.call(reader, attachment);
				await vi.waitFor(() => expect(mockStartChat).toHaveBeenCalledOnce());
				request.reject(
					scenario.startsWith('unknown')
						? new TypeError('Synthetic connection loss')
						: new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'),
				);
			}
			const unknown = scenario.startsWith('unknown');
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());
			await flushPromises();
			expect(controller.isDirectAdmissionPending(draft.id)).toBe(false);
			expect(composer.draftSnapshot(draft.id)).toMatchObject({
				text: unknown || scenario.includes('retained') ? newerText : 'Initial prompt\n\nNewer edit',
				attachments: [attachment, newerAttachment],
			});
			expect(deps.sessions.startupByChatId).toMatchObject({
				[draft.id]: { firstMessage: '', initialImages: [] },
			});
			if (background) expect(composer.inputText).toBe('Unrelated input');
			const attempts = mockStartChat.mock.calls.length;
			deps.sessions.selectedChatId = draft.id;
			deps.sessions.selectedChat = draft;
			controller.handleChatSwitch(draft.id);
			await flushPromises();
			expect(mockStartChat).toHaveBeenCalledTimes(attempts);
		} finally {
			read.mockRestore();
			drafts.destroy();
		}
	});

	it('keeps queued draft startup isolated from a re-entrant active-chat switch', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			agentId: 'codex',
			model: 'gpt-5.6-sol',
			agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		});
		const anthropicChat = createRunningChat({
			id: 'anthropic-1',
			agentId: 'direct-anthropic-compatible',
			model: 'claude-sonnet-4-5',
			apiProviderId: 'anthropic-provider',
			modelEndpointId: 'anthropic-messages-endpoint',
			modelProtocol: 'anthropic-messages',
			agentSettings: {
				ownerId: 'direct-anthropic-compatible',
				schemaVersion: 1,
				values: {},
			},
		});
		const { deps } = createDeps(draft);
		deps.sessions.byId[anthropicChat.id] = anthropicChat;
		deps.sessions.startupByChatId = {
			'draft-1': createDraftStartup({
				agentId: 'codex',
				model: 'gpt-5.6-sol',
				thinkingMode: 'high',
				agentSettings: {
					ownerId: 'codex',
					schemaVersion: 1,
					values: { reasoningEffort: 'high' },
				},
				firstMessage: 'auto-start command',
			}),
		};
		deps.agentState.setModelSelection.mockImplementation((selection) => {
			deps.agentState.model = selection.model;
			deps.agentState.apiProviderId = selection.apiProviderId;
			deps.agentState.modelEndpointId = selection.modelEndpointId;
			deps.agentState.modelProtocol = selection.modelProtocol;
		});
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-1',
			chatId: 'draft-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('draft-1');
		deps.sessions.selectedChatId = anthropicChat.id;
		deps.sessions.selectedChat = anthropicChat;
		controller.handleChatSwitch(anthropicChat.id);

		expect(deps.agentState.modelEndpointId).toBe('anthropic-messages-endpoint');
		await vi.waitFor(() => expect(mockStartChat).toHaveBeenCalledOnce());
		expect(mockStartChat).toHaveBeenCalledWith(
			expect.objectContaining({
				agentId: 'codex',
				model: 'gpt-5.6-sol',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				thinkingMode: 'high',
				agentSettings: expect.objectContaining({
					ownerId: 'codex',
					values: { reasoningEffort: 'high' },
				}),
				command: 'auto-start command',
			}),
		);
	});

	it('rejects a draft whose authoritative startup settings are missing', async () => {
		const draft = createRunningChat({ id: 'draft-1', status: 'draft' });
		const { deps } = createDeps(draft);
		deps.composerState.inputText = 'preserve this draft';

		const outcome = await new ConversationSessionController(deps).submitForChat('draft-1');

		expect(outcome).toBe('rejected');
		expect(mockStartChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('preserve this draft');
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'draft-1',
			'error',
			'Failed to start chat: This draft is missing its startup settings. Create a new chat and try again.',
		);
	});

	it('keeps a failed draft submission visible and retryable', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			model: 'opus',
		});
		const { deps } = createDeps(draft);
		deps.sessions.isDraft = vi.fn(() => true);
		deps.sessions.startupByChatId = { 'draft-1': createDraftStartup() };
		deps.composerState.inputText = 'retry this request';
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		mockStartChat.mockRejectedValueOnce(
			new ApiError(400, 'startup unavailable', 'VALIDATION_FAILED'),
		);

		const controller = new ConversationSessionController(deps);
		await expect(controller.submitForChat('draft-1')).resolves.toBe('rejected');

		expect(deps.sessions.byId['draft-1'].status).toBe('draft');
		expect(controller.isDirectAdmissionPending('draft-1')).toBe(false);
		expect(deps.composerState.inputText).toBe('retry this request');
		expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
			'draft-1',
			'error',
			expect.stringContaining('startup unavailable'),
		);
	});

	it.each(['local', '22222222-2222-4222-8222-222222222222'])(
		'refreshes a draft path on %s after an unavailable rejection',
		async (executorId) => {
			const draft = createRunningChat({
				id: 'draft-1',
				executorId,
				status: 'draft',
				projectPath: '/workspace/draft-project',
			});
			const { deps } = createDeps(draft);
			deps.sessions.isDraft = vi.fn(() => true);
			deps.sessions.startupByChatId = { 'draft-1': createDraftStartup() };
			deps.composerState.inputText = 'start this project';
			mockStartChat.mockRejectedValueOnce(
				new ApiError(409, 'Project folder unavailable', 'PROJECT_UNAVAILABLE'),
			);

			await expect(new ConversationSessionController(deps).submitForChat('draft-1')).resolves.toBe(
				'rejected',
			);

			expect(deps.onProjectUnavailable).toHaveBeenCalledWith({
				kind: 'path',
				executorId,
				projectPath: '/workspace/draft-project',
			});
		},
	);

	it('marks draft startup as submitting before attachment reads complete', async () => {
		const draft = createRunningChat({
			id: 'draft-1',
			status: 'draft',
			model: 'opus',
		});
		const { deps } = createDeps(draft);
		deps.sessions.isDraft = vi.fn(() => true);
		deps.sessions.startupByChatId = { 'draft-1': createDraftStartup() };
		deps.composerState.inputText = 'start from draft';
		deps.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		deps.composerState.contentRevision = 1;
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 2;
			return deps.composerState.contentRevision;
		});
		mockStartChat.mockResolvedValueOnce({
			success: true,
			commandType: 'chat-start',
			clientRequestId: 'req-1',
			chatId: 'draft-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: createServerEntry('draft-1'),
		});

		class ControlledFileReader {
			result: string | null = null;
			error: DOMException | null = null;
			onload: (() => void) | null = null;
			onerror: (() => void) | null = null;
			onabort: (() => void) | null = null;

			readAsDataURL(file: Blob): void {
				this.result = `data:${file.type};base64,aGVsbG8=`;
				readers.push(this);
			}
		}
		const readers: ControlledFileReader[] = [];
		const originalFileReader = globalThis.FileReader;
		vi.stubGlobal('FileReader', ControlledFileReader);
		const controller = new ConversationSessionController(deps);

		try {
			const firstSubmit = controller.submitForChat('draft-1');

			expect(readers).toHaveLength(1);
			expect(controller.isDirectAdmissionPending('draft-1')).toBe(true);
			expect(deps.composerState.inputText).toBe('');
			deps.composerState.inputText = 'next message';
			deps.composerState.contentRevision += 1;

			expect(await controller.submitForChat('draft-1')).toBe('no-op');
			expect(await controller.submitComposerWithSteerPreference('draft-1')).toBe('no-op');

			expect(readers).toHaveLength(1);
			readers[0].onload?.();
			await firstSubmit;

			expect(mockStartChat).toHaveBeenCalledTimes(1);
			expect(controller.isDirectAdmissionPending('draft-1')).toBe(false);
			expect(mockStartChat).toHaveBeenCalledWith(
				expect.objectContaining({
					images: [
						{
							data: 'data:text/plain;base64,aGVsbG8=',
							name: 'hello.txt',
							mimeType: 'text/plain',
						},
					],
				}),
			);
			expect(mockStartChat.mock.calls[0][0]).not.toHaveProperty('options');
			expect(deps.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
			expect(deps.composerState.inputText).toBe('next message');
		} finally {
			vi.stubGlobal('FileReader', originalFileReader);
		}
	});

	it.each(['submit', 'steer', 'bypass', 'approve-edits'])(
		'preserves inputs when an unassigned provider blocks %s',
		async (route) => {
			const { deps } = createDeps(
				createRunningChat({ apiProviderId: 'profile_one', modelEndpointId: 'profile_one_openai' }),
			);
			deps.agentState.apiProviderId = 'profile_one';
			deps.agentState.modelEndpointId = 'profile_one_openai';
			deps.composerState.inputText = 'Keep this input';
			const request: PendingPermissionRequest = {
				permissionOccurrenceId: 'plan-exit-1',
				requestedTool: new ExitPlanModeToolUseMessage('', 'plan-1', 'Synthetic plan'),
			};
			deps.conversationUi.pendingPermissionRequests = [request];
			const controller = new ConversationSessionController(deps);
			if (route === 'submit') expect(await controller.submitForChat('chat-1')).toBe('no-op');
			else if (route === 'steer')
				expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
			else
				controller.handleExitPlanModeForChat(
					'chat-1',
					request.permissionOccurrenceId,
					route,
					'Synthetic plan',
				);
			await flushPromises();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockStartChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Keep this input');
			expect(deps.conversationUi.pendingPermissionRequests).toEqual([request]);
			expect(deps.conversationUi.finishPlanModeForChat).not.toHaveBeenCalled();
		},
	);
});
