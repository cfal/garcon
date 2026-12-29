import {
	mockForkChat,
	mockGetChatExecutionControl,
	mockRunChat,
	mockHandoffChat,
	mockCreateQueuedInput,
	mockSteerChat,
	mockUpdateChatModel,
	mockScheduleChatPrompt,
	flushPromises,
	createRunningChat,
	emptyControl,
	controlWithQueue,
	mountedTranscriptFixture,
	createServerEntry,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render } from '@testing-library/svelte';
import PromptComposerTestHost from '$lib/components/chat/composer/__tests__/PromptComposerTestHost.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
import { runChat, updateChatModel, updateExecutionSettings } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import * as m from '$lib/paraglide/messages.js';
import type { QueueEntryOwner } from '$shared/queue-state';
import { clearChat } from '$lib/api/chat-clear.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { trackScriptPolicyWrite } from '../script-policy-write-barrier.js';
import { CurrentConversationPanelTranscript } from '../current-conversation-panel-transcript.js';
import type { ResolvedModelSelection } from '$shared/start-selection';
import type { QueueEntry } from '$shared/queue-state';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types.js';
import { ConversationUiState } from '../conversation-ui-state.svelte.js';
import { ComposerState } from '$lib/chat/composer/composer.svelte.js';
import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';

describe('ConversationSessionController', () => {
	describe('queued agent handoff', () => {
		const remoteExecutorId = '22222222-2222-4222-8222-222222222222';

		function busyController(overrides: Partial<ChatSessionRecord> = {}) {
			const { deps } = createDeps(createRunningChat({ isProcessing: true, ...overrides }));
			deps.agentState.setModelSelection.mockImplementation((selection: ResolvedModelSelection) => {
				Object.assign(deps.agentState, selection);
			});
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			function showCodexSwitch(stage: 'pending' | 'queued') {
				if (stage === 'pending') return pickCodex(controller);
				deps.conversationUi.getExecutionControl.mockReturnValue(
					controlWithQueue({ entries: [switchingEntry('codex')] }),
				);
				controller.reconcileDisplayedSelection();
			}
			return { deps, controller, showCodexSwitch };
		}

		function pickCodex(controller: ConversationSessionController): void {
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });

			controller.reconcileDisplayedSelection();
		}

		async function pickRemoteClaude(controller: ConversationSessionController) {
			controller.handleModelSelectionChange({
				executorId: remoteExecutorId,
				agentId: 'claude',
				modelValue: 'sonnet',
			});
			await controller.executorHandoff.confirm('/worker/project');
			await vi.waitFor(() => expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull());
		}

		function queuedResponse() {
			return {
				success: true as const,
				commandType: 'queue-entry-create' as const,
				clientRequestId: 'req-queued',
				chatId: 'chat-1',
				status: 'accepted' as const,
				acceptedAt: '2026-08-04T00:00:00.000Z',
				entryId: 'entry-1',
				control: emptyControl(),
			};
		}

		function switchingEntry(agentId: string, owner: Partial<QueueEntryOwner> = {}): QueueEntry {
			return {
				id: `entry-${agentId}`,
				content: 'Synthetic queued prompt',
				kind: 'turn',
				attachments: [],
				owner: { agentId, executorId: 'local', model: 'gpt-5.5', ...owner },
				revision: 1,
				createdAt: '2026-08-04T00:00:00.000Z',
				updatedAt: '2026-08-04T00:00:00.000Z',
			};
		}

		it.each([
			['pending', 'bypass'],
			['pending', 'approve-edits'],
			['pending', 'bypass-new'],
			['queued', 'bypass'],
			['queued', 'bypass-new'],
		] as const)(
			'keeps the %s permission mode when exiting the running plan with %s',
			async (stage, choice) => {
				const { deps, controller, showCodexSwitch } = busyController({ permissionMode: 'plan' });
				showCodexSwitch(stage);
				deps.conversationUi.previousPermissionMode = 'acceptEdits';
				const displayedMode = deps.agentState.permissionMode;
				controller.handleExitPlanModeForChat('chat-1', 'permission-1', choice, 'Synthetic plan');
				await flushPromises();

				expect(deps.conversationUi.finishPlanModeForChat).toHaveBeenCalledWith('chat-1');
				expect(deps.agentState.permissionMode).toBe(displayedMode);
			},
		);

		it('keeps a busy pick pending and shows it in the composer selection', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();

			expect(mockHandoffChat).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			expect(controller.pendingAgentHandoff('chat-1')?.request).toEqual({
				expectedAgentOwnershipEpoch: 'epoch-1',
				target: expect.objectContaining({
					agentId: 'codex',
					model: 'gpt-5.5',
					executorId: 'local',
				}),
			});
			expect(deps.agentState.agentId).toBe('codex');
		});

		function literalChatWithFutureAgent(stage: 'pending' | 'queued') {
			const { deps, controller, showCodexSwitch } = busyController();
			const metadata = deps.modelCatalog.getAgent('claude')!;
			deps.modelCatalog.getAgent.mockImplementation((id) => ({
				...metadata,
				id,
				executionPolicy: id === 'claude' ? 'literal' : 'conversation',
			}));
			showCodexSwitch(stage);
			return { deps, controller };
		}

		it.each(['pending', 'queued'] as const)(
			'keeps literal scheduling on the chat with a %s switch',
			async (stage) => {
				const { deps, controller } = literalChatWithFutureAgent(stage);
				const prompt = '  /usr/bin/date  ';
				deps.composerState.inputText = `/in 5m ${prompt}`;
				mockScheduleChatPrompt.mockRejectedValueOnce(
					new ApiError(409, 'Synthetic schedule rejection'),
				);
				await controller.submitForChat('chat-1');
				expect(mockScheduleChatPrompt).toHaveBeenCalledWith({
					chatId: 'chat-1',
					duration: '5m',
					prompt,
					expectedSelection: {
						agentId: 'claude',
						model: deps.sessions.byId['chat-1'].model,
						agentOwnershipEpoch: 'epoch-1',
					},
				});
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			},
		);

		it('keeps literal fork guards and normalizes ordinary input for the pending conversational agent', async () => {
			const { deps, controller } = literalChatWithFutureAgent('pending');
			deps.composerState.inputText = '/fork';
			deps.composerState.images = [new File(['synthetic'], 'note.txt', { type: 'text/plain' })];
			expect(await controller.submitForChat('chat-1')).toBe('rejected');
			deps.composerState.images = [];
			deps.composerState.inputText = '/fork extra  ';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({ content: '/fork extra' }),
			);
			expect(mockForkChat).not.toHaveBeenCalled();
		});

		it('runs a chat fork on its own executor when the pending catalog disappears', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			const metadata = deps.modelCatalog.getAgent('claude')!;
			deps.modelCatalog.getAgent.mockImplementation((id) => (id === 'codex' ? null : metadata));
			deps.composerState.inputText = '/fork';
			deps.modelCatalog.supportsForkWhileRunning.mockReturnValue(true);
			mockForkChat.mockRejectedValueOnce(new ApiError(409, 'Synthetic fork failure'));
			await controller.submitForChat('chat-1');
			expect(mockForkChat).toHaveBeenCalledOnce();
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		});

		it.each(['pending', 'queued'] as const)(
			'holds chat commands without owner metadata beside a %s switch',
			async (stage) => {
				const { deps, controller } = literalChatWithFutureAgent(stage);
				const destination = deps.modelCatalog.getAgent('codex')!;
				deps.modelCatalog.getAgent.mockImplementation((id) =>
					id === 'codex' ? destination : null,
				);
				deps.modelCatalog.supportsFork.mockReturnValue(false);
				deps.modelCatalog.supportsSteering.mockReturnValue(false);
				const pending = controller.pendingAgentHandoff('chat-1');
				for (const text of [
					'/fork',
					'/compact',
					'/handoff next',
					'/steer next',
					'/in 5m   echo hi  ',
					'/rename title',
				]) {
					deps.composerState.inputText = text;
					expect(await controller.submitForChat('chat-1')).toBe('no-op');
					expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
					expect(deps.composerState.inputText).toBe(text);
					expect(controller.pendingAgentHandoff('chat-1')).toBe(pending);
				}
				expect(mockScheduleChatPrompt).not.toHaveBeenCalled();
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
				expect(deps.sessions.renameChat).not.toHaveBeenCalled();

				mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
				deps.composerState.inputText = 'Ordinary input';
				expect(await controller.submitForChat('chat-1')).toBe('accepted');
				expect(mockCreateQueuedInput).toHaveBeenCalledWith(
					expect.objectContaining({ content: 'Ordinary input' }),
				);
			},
		);

		it('allows chat commands when the pending catalog disappears', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			const metadata = deps.modelCatalog.getAgent('claude')!;
			deps.modelCatalog.getAgent.mockImplementation((id) => (id === 'codex' ? null : metadata));
			deps.composerState.inputText = '/rename Synthetic title';
			await controller.submitComposerWithSteerPreference('chat-1');
			expect(deps.sessions.renameChat).toHaveBeenCalledWith('chat-1', 'Synthetic title');
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		});

		it.each(['selection', 'ownership'])('releases a pending handoff after %s changes during file preparation', async change => {
			const { deps } = createDeps(createRunningChat({ isProcessing: true }));
			const composer = new ComposerState(new ChatDraftStore(), {
				get activeChatId() { return deps.sessions.selectedChatId; },
			});
			const controller = new ConversationSessionController({ ...deps, composerState: composer });
			controller.handleChatSwitchIfChanged('chat-1');
			pickCodex(controller);
			const handoff = controller.pendingAgentHandoff('chat-1');
			if (!handoff) throw new Error('Missing handoff');
			const attachment = new File(['test'], 'test.png', { type: 'image/png' });
			composer.inputText = 'original';
			composer.images = [attachment];
			const reading = Promise.withResolvers<FileReader>();
			const read = FileReader.prototype.readAsDataURL;
			const spy = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementationOnce(function (this: FileReader) {
				reading.resolve(this);
			});
			try {
				const submission = controller.submitForChat('chat-1');
				const reader = await reading.promise;
				expect(deps.conversationUi.pendingAgentHandoffs.isSubmitting(handoff)).toBe(true);
				if (change === 'selection') {
					deps.sessions.selectedChatId = 'other';
					composer.inputText = 'unrelated';
				} else deps.sessions.byId['chat-1'].agentOwnershipEpoch = 'next';
				read.call(reader, attachment);
				expect(await submission).toBe('rejected');
				expect(mockRunChat).not.toHaveBeenCalled();
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
				expect(composer.draftSnapshot('chat-1')).toMatchObject({ text: 'original', attachments: [attachment] });
				if (change === 'selection') expect(composer.inputText).toBe('unrelated');
				expect(deps.conversationUi.pendingAgentHandoffs.isSubmitting(handoff)).toBe(false);
			} finally {
				spy.mockRestore();
			}
		});

		it('checks the chat executor for Ctrl+Enter on an executor command', async () => {
			const { deps, controller } = busyController({ executorId: remoteExecutorId });
			deps.agentState.executorId = 'local';
			deps.canSubmitToExecutor.mockImplementation(id => id === 'local');
			deps.composerState.inputText = '/compact';

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
			expect(deps.canSubmitToExecutor).toHaveBeenCalledWith(remoteExecutorId);
			expect(mockSteerChat).not.toHaveBeenCalled();
		});

		it.each([' /clear', '/clear\u00a0'])('queues padded %j on Ctrl+Enter during an active turn', async input => {
			const { deps, controller } = busyController();
			deps.composerState.inputText = input;
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(expect.objectContaining({ content: '/clear' }));
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(controller.clearHistory.isOpen).toBe(false);
			expect(clearChat).not.toHaveBeenCalled();
		});

		it('queues the next message with the pick and clears it once accepted', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const pending = controller.pendingAgentHandoff('chat-1');
			deps.composerState.inputText = 'Continue on the new agent';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitForChat('chat-1')).toBe('accepted');

			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					content: 'Continue on the new agent',
					expectedAgentId: 'claude',
					expectedAgentOwnershipEpoch: 'epoch-1',
					handoff: pending?.request,
				}),
			);
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		it('keeps the pick and the draft when queueing is rejected', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			deps.composerState.inputText = 'Retry me';
			mockCreateQueuedInput.mockRejectedValueOnce(
				new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'),
			);

			expect(await controller.submitForChat('chat-1')).toBe('rejected');

			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(deps.composerState.inputText).toBe('Retry me');
		});

		it.each(['queued', 'dispatched'] as const)(
			'retires the exact pick after a lost reply even if the path is canonicalized (%s)',
			async (observed) => {
				const { deps } = createDeps(createRunningChat({ isProcessing: true }));
				const conversationUi = new ConversationUiState();
				const controller = new ConversationSessionController({ ...deps, conversationUi });
				controller.handleChatSwitchIfChanged('chat-1');
				pickCodex(controller);
				await flushPromises();
				deps.composerState.inputText = 'Synthetic handoff with a lost reply';
				mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));
				mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));

				expect(await controller.submitForChat('chat-1')).toBe('unknown');
				expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();

				conversationUi.setExecutionControlFromLiveUpdate('chat-1', {
					...emptyControl(),
					version: 2,
				});
				const handoffMessageId = mockCreateQueuedInput.mock.lastCall?.[0].clientMessageId;
				expect(handoffMessageId).toEqual(expect.any(String));
				const entry = switchingEntry('codex', { projectPath: '/canonical/project' });
				const matching =
					observed === 'queued'
						? controlWithQueue({
								entries: [{ ...entry, handoffMessageId }],
							})
						: controlWithQueue({
								recentlyDispatched: [
									{
										entryId: entry.id,
										revision: 1,
										dispatchedAt: entry.updatedAt,
										handoffMessageId,
									},
								],
							});
				conversationUi.setExecutionControlFromLiveUpdate('chat-1', { ...matching, version: 1 });
				expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();

				conversationUi.setExecutionControlFromLiveUpdate('chat-1', { ...matching, version: 3 });
				conversationUi.setExecutionControlFromLiveUpdate('chat-1', {
					...emptyControl(),
					version: 4,
				});

				expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
				deps.composerState.inputText = 'Synthetic follow-up on the original agent';
				mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
				expect(await controller.submitForChat('chat-1')).toBe('accepted');
				expect(mockCreateQueuedInput.mock.lastCall?.[0].handoff).toBeUndefined();
			},
		);

		it('runs an idle chat on the pick without same-agent overrides', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const pending = controller.pendingAgentHandoff('chat-1');
			const idle = { ...deps.sessions.byId['chat-1'], isProcessing: false, processingPhase: null };
			deps.sessions.byId['chat-1'] = idle;
			deps.sessions.selectedChat = idle;
			deps.composerState.inputText = 'Start on the new agent';
			const handedOff = {
				...createServerEntry('chat-1'),
				agentId: 'codex',
				model: 'gpt-5.5',
				agentOwnershipEpoch: 'epoch-target',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			};
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-run',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-08-04T00:00:00.000Z',
				chat: handedOff,
			});

			expect(await controller.submitForChat('chat-1')).toBe('accepted');

			const request = mockRunChat.mock.calls[0][0];
			expect(request.handoff).toEqual(pending?.request);
			expect(request).not.toHaveProperty('permissionConfirmation');
			for (const override of [
				'model',
				'apiProviderId',
				'modelEndpointId',
				'modelProtocol',
				'permissionMode',
				'thinkingMode',
				'agentSettings',
			])
				expect(request).not.toHaveProperty(override);
			expect(mockHandoffChat).not.toHaveBeenCalled();
			expect(deps.sessions.reconcileAcceptedHandoffProjection).toHaveBeenCalledWith(handedOff);
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		const rejections = [
			{ errorCode: 'SESSION_BUSY', status: 409, stale: false },
			{ errorCode: 'STALE_CHAT_OWNERSHIP', status: 409, stale: true },
			{ errorCode: 'VALIDATION_FAILED', status: 400, stale: false },
		] as const;

		it.each(rejections)(
			'keeps the pick and the draft after a handoff run rejected with $errorCode',
			async ({ errorCode, status, stale }) => {
				const { deps, controller } = busyController();
				pickCodex(controller);
				await flushPromises();
				const pending = controller.pendingAgentHandoff('chat-1');
				const idle = {
					...deps.sessions.byId['chat-1'],
					isProcessing: false,
					processingPhase: null,
				};
				deps.sessions.byId['chat-1'] = idle;
				deps.sessions.selectedChat = idle;
				deps.composerState.inputText = 'Start on the new agent';
				mockRunChat.mockRejectedValueOnce(
					new ApiError(status, 'Rejected', errorCode, undefined, errorCode === 'SESSION_BUSY'),
				);

				expect(await controller.submitForChat('chat-1')).toBe('rejected');

				expect(mockRunChat).toHaveBeenCalledOnce();
				expect(mockRunChat.mock.calls[0][0].handoff).toEqual(pending?.request);
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalledTimes(stale ? 1 : 0);
				expect(controller.pendingAgentHandoff('chat-1')).toBe(pending);
				expect(deps.composerState.inputText).toBe('Start on the new agent');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				);
			},
		);

		it.each(rejections)(
			'recovers the queue, the pick and the draft after a handoff message rejected with $errorCode',
			async ({ errorCode, status, stale }) => {
				const { deps, controller } = busyController();
				pickCodex(controller);
				await flushPromises();
				const pending = controller.pendingAgentHandoff('chat-1');
				deps.composerState.inputText = 'Queue on the new agent';
				mockGetChatExecutionControl.mockClear();
				mockCreateQueuedInput.mockRejectedValueOnce(new ApiError(status, 'Rejected', errorCode));

				expect(await controller.submitForChat('chat-1')).toBe('rejected');

				expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
				expect(mockCreateQueuedInput.mock.calls[0][0].handoff).toEqual(pending?.request);
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalledTimes(stale ? 1 : 0);
				expect(controller.pendingAgentHandoff('chat-1')).toBe(pending);
				expect(deps.composerState.inputText).toBe('Queue on the new agent');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				);
				if (stale) expect(mockGetChatExecutionControl).toHaveBeenCalledWith('chat-1');
				else expect(mockGetChatExecutionControl).not.toHaveBeenCalled();
			},
		);

		it('queues a steer-preferred submission with the pick instead of steering', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			deps.composerState.inputText = 'Steer-shortcut text';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');

			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					handoff: expect.objectContaining({ expectedAgentOwnershipEpoch: 'epoch-1' }),
				}),
			);
		});

		it.each(['accepted', 'busy'])(
			'sends an idle selection with a remembered bypass mode without a review: %s',
			async (outcome) => {
				const chat = createRunningChat();
				const { deps } = createDeps(chat);
				const controller = new ConversationSessionController({
					...deps,
					getExecutionDefaults: (id) => ({
						...deps.getExecutionDefaults(id),
						permissionMode: 'bypassPermissions',
					}),
				});
				controller.handleChatSwitchIfChanged(chat.id);
				if (outcome === 'busy')
					mockHandoffChat.mockRejectedValueOnce(
						new ApiError(409, 'Busy', 'AGENT_HANDOFF_REQUIRES_IDLE'),
					);
				pickCodex(controller);
				await vi.waitFor(() => expect(controller.isDirectAdmissionPending(chat.id)).toBe(false));
				expect(mockHandoffChat).toHaveBeenCalledOnce();
				const request = mockHandoffChat.mock.calls[0][0];
				expect(request.handoff.target).toMatchObject({
					agentId: 'codex',
					permissionMode: 'bypassPermissions',
				});
				expect(request).not.toHaveProperty('permissionConfirmation');
				const pending = controller.pendingAgentHandoff(chat.id);
				if (outcome === 'busy') {
					expect(pending?.request.target.permissionMode).toBe('bypassPermissions');
					expect(pending?.selection.permissionMode).toBe('bypassPermissions');
				} else expect(pending).toBeNull();
				expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			},
		);

		it('defers a pick that the server finds busy after a local idle check', async () => {
			const { deps } = createDeps(createRunningChat());
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			mockHandoffChat.mockRejectedValueOnce(
				new ApiError(409, 'Synthetic busy rejection', 'AGENT_HANDOFF_REQUIRES_IDLE'),
			);
			pickCodex(controller);
			await vi.waitFor(() => expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull());
			expect(mockHandoffChat).toHaveBeenCalledOnce();
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		});

		it('keeps the next pick when an earlier turn reaches it before an intervening switch', async () => {
			const { deps, controller } = busyController();
			const back = switchingEntry('claude', { model: 'sonnet', projectPath: '/workspace/project' });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex'), back] }),
			);
			pickCodex(controller);
			const moved = createRunningChat({
				isProcessing: true,
				agentId: 'codex',
				model: 'gpt-5.5',
				agentOwnershipEpoch: 'epoch-2',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			});
			deps.sessions.byId['chat-1'] = moved;
			deps.sessions.selectedChat = moved;
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [back] }),
			);
			controller.reconcileDisplayedSelection();
			expect(controller.pendingAgentHandoff('chat-1')?.selection.agentId).toBe('codex');
			deps.composerState.inputText = 'After the intervening turn';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput.mock.calls[0][0]).toMatchObject({
				handoff: { expectedAgentOwnershipEpoch: 'epoch-2', target: { agentId: 'codex' } },
				expectedQueueDestination: { agentId: 'claude', tailEntryId: back.id },
			});
		});

		it.each(['model', 'executor'] as const)(
			'returns across executors via the %s picker',
			async (source) => {
				const { deps, controller } = busyController();
				await pickRemoteClaude(controller);
				controller.reconcileDisplayedSelection();
				expect(deps.agentState.executorId).toBe(remoteExecutorId);
				controller.handleModelSelectionChange({
					executorId: 'local',
					agentId: 'claude',
					modelValue: 'opus',
					source,
				});
				await flushPromises();
				expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
				if (source === 'model') {
					expect(mockUpdateChatModel).toHaveBeenCalledWith(
						expect.objectContaining({ model: 'opus' }),
					);
				} else {
					expect(mockUpdateChatModel).not.toHaveBeenCalled();
				}
			},
		);

		it('keeps an editor draft off a different queue tail or a different durable owner', async () => {
			const { deps, controller } = busyController();
			const local = {
				agentId: 'claude',
				model: 'sonnet',
				executorId: 'local',
				projectPath: '/workspace/project',
			};
			const remote = {
				agentId: 'codex',
				model: 'gpt-5.5',
				executorId: remoteExecutorId,
				projectPath: '/worker/project',
			};
			const tail = { ...switchingEntry('codex'), owner: remote };
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [tail] }),
			);
			await expect(
				controller.createQueueEntryForChat('chat-1', 'saved local draft', local),
			).rejects.toMatchObject({ status: 409, errorCode: 'STALE_CHAT_OWNERSHIP' });
			deps.conversationUi.getExecutionControl.mockReturnValue(emptyControl());
			await expect(
				controller.createQueueEntryForChat('chat-1', 'saved remote draft', remote),
			).rejects.toMatchObject({ status: 409, errorCode: 'STALE_CHAT_OWNERSHIP' });
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();

			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [tail] }),
			);
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			await controller.createQueueEntryForChat('chat-1', 'same remote destination', remote);
			expect(mockCreateQueuedInput.mock.calls[0][0].expectedQueueDestination).toEqual({
				agentId: remote.agentId,
				executorId: remote.executorId,
				projectPath: remote.projectPath,
				tailEntryId: tail.id,
			});
		});

		it('keeps a pick across an ownership change and sends it against the current epoch', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const moved = { ...deps.sessions.byId['chat-1'], agentOwnershipEpoch: 'epoch-2' };
			deps.sessions.byId['chat-1'] = moved;
			deps.sessions.selectedChat = moved;
			controller.handleChatSwitchIfChanged('chat-1');
			expect(deps.agentState.agentId).toBe('codex');
			deps.composerState.inputText = 'Still meant for Codex';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitForChat('chat-1')).toBe('accepted');

			expect(mockCreateQueuedInput.mock.calls[0][0].handoff).toMatchObject({
				expectedAgentOwnershipEpoch: 'epoch-2',
				target: { agentId: 'codex' },
			});
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		it('retires a pending pick after a lost direct reply when its destination takes ownership', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			const idle = createRunningChat();
			deps.sessions.byId['chat-1'] = idle;
			deps.sessions.selectedChat = idle;
			deps.composerState.inputText = 'Start with the new agent';
			mockRunChat.mockRejectedValue(new TypeError('connection closed'));
			expect(await controller.submitForChat('chat-1')).toBe('unknown');
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();

			const moved = createRunningChat({
				agentId: 'codex',
				agentOwnershipEpoch: 'epoch-2',
				model: 'gpt-5.5',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
				isProcessing: true,
			});
			deps.sessions.byId['chat-1'] = moved;
			deps.sessions.selectedChat = moved;
			controller.handleChatSwitchIfChanged('chat-1');
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
			deps.composerState.inputText = 'Continue on this owner';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput.mock.calls[0][0].handoff).toBeUndefined();
		});

		it('keeps settings editable when only pins for the current selection remain', () => {
			const { deps, controller } = busyController();
			const head = switchingEntry('claude', { model: 'sonnet', projectPath: '/workspace/project' });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [head] }),
			);
			controller.reconcileDisplayedSelection();

			expect(controller.executionSettingsLocked('chat-1')).toBe(false);
			expect(deps.agentState.agentSettings).toEqual(deps.sessions.selectedChat?.agentSettings);
		});

		it.each(['turn', 'steer'] as const)(
			'restores settings for a paused %s without sending to the hidden queue tail',
			async (kind) => {
				const { deps, controller } = busyController({ isProcessing: false });
				const head = switchingEntry('claude', { model: 'opus', projectPath: '/workspace/project' });
				head.kind = kind;
				const tail = switchingEntry('codex');
				deps.conversationUi.getExecutionControl.mockReturnValue(
					controlWithQueue({
						entries: [head, tail],
						pause: {
							kind: 'queued-turn-failed',
							entryId: head.id,
							id: 'pause',
							pausedAt: head.createdAt,
						},
					}),
				);
				controller.reconcileDisplayedSelection();
				expect(controller.executionSettingsLocked('chat-1')).toBe(false);
				expect(deps.agentState).toMatchObject({ agentId: 'claude', model: 'sonnet' });
				deps.composerState.inputText = 'Keep this draft';
				expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
				expect(mockCreateQueuedInput).not.toHaveBeenCalled();
				expect(deps.composerState.inputText).toBe('Keep this draft');
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
				await flushPromises();
				expect(mockUpdateChatModel).toHaveBeenCalledWith(
					expect.objectContaining({ model: 'opus' }),
				);
			},
		);

		it.each(['pending', 'queued'] as const)(
			'keeps a %s selection on late durable model confirmation',
			async (kind) => {
				const { deps, controller, showCodexSwitch } = busyController();
				deps.sessions.patchChat.mockImplementation(
					(chatId: string, patch: Partial<ChatSessionRecord>) => {
						Object.assign(deps.sessions.byId[chatId], patch);
					},
				);
				const response = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
				mockUpdateChatModel.mockReturnValueOnce(response.promise);
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
				await flushPromises();
				expect(deps.sessions.byId['chat-1'].model).toBe('opus');
				showCodexSwitch(kind);
				response.resolve({
					success: true,
					chatId: 'chat-1',
					model: 'opus',
					apiProviderId: null,
					modelEndpointId: null,
					modelProtocol: null,
				});
				await deps.sessions.settingsMutations.pendingFor('chat-1');
				expect(deps.sessions.byId['chat-1'].model).toBe('opus');
				expect(deps.agentState).toMatchObject({ agentId: 'codex', model: 'gpt-5.5' });
			},
		);

		it('applies the chosen model when returning to the durable agent', async () => {
			const { controller } = busyController();
			pickCodex(controller);
			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
			await flushPromises();
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
			expect(mockUpdateChatModel).toHaveBeenCalledWith(
				expect.objectContaining({
					chatId: 'chat-1',
					expectedAgentOwnershipEpoch: 'epoch-1',
					model: 'opus',
				}),
			);
		});

		it('normalizes thinking mode when changing a pending model', () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			controller.handleThinkingModeChange('high');
			controller.reconcileDisplayedSelection();
			expect(deps.agentState.thinkingMode).toBe('high');
			deps.modelCatalog.getThinkingModes.mockReturnValue(['none']);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5-mini' });
			expect(controller.pendingAgentHandoff('chat-1')?.request.target).toMatchObject({
				model: 'gpt-5.5-mini',
				thinkingMode: 'none',
			});
		});

		it('queues Ctrl+Enter when a pinned tail differs only in permission mode', async () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('claude', {
				model: 'sonnet',
				projectPath: '/workspace/project',
				permissionMode: 'plan',
			});
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			controller.reconcileDisplayedSelection();
			deps.composerState.inputText = 'Use the pinned plan mode';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					expectedQueueDestination: expect.objectContaining({ tailEntryId: entry.id }),
				}),
			);
		});

		it('queues a steer-preferred submission behind a queued switch instead of steering', async () => {
			const { deps, controller } = busyController();
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex')] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');
			deps.composerState.inputText = 'Meant for the queued agent';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');

			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
		});

		it('keeps another chat pick across chat switches', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const other = createRunningChat({
				id: 'chat-2',
				agentId: 'amp',
				model: 'smart',
				agentSettings: { ownerId: 'amp', schemaVersion: 1, values: {} },
			});
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChatId = other.id;
			deps.sessions.selectedChat = other;
			controller.handleChatSwitchIfChanged(other.id);
			expect(deps.agentState.agentId).toBe('amp');

			deps.sessions.selectedChatId = 'chat-1';
			deps.sessions.selectedChat = deps.sessions.byId['chat-1'];
			controller.handleChatSwitchIfChanged('chat-1');

			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			expect(deps.agentState.agentId).toBe('codex');
		});

		it('shows the last queued switch target and locks its settings', () => {
			const { deps, controller } = busyController();
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex')] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');

			expect(deps.agentState.agentId).toBe('codex');
			expect(controller.executionSettingsLocked('chat-1')).toBe(true);
			controller.handlePermissionModeChange('plan');
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5-mini' });
			expect(updateExecutionSettings).not.toHaveBeenCalled();
			expect(mockUpdateChatModel).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'info',
				m.chat_notice_queued_agent_settings_locked(),
			);

			controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'sonnet' });
			controller.handleChatSwitchIfChanged('chat-1');
			expect(controller.pendingAgentHandoff('chat-1')?.request.target.agentId).toBe('claude');
			expect(controller.executionSettingsLocked('chat-1')).toBe(false);
			expect(deps.agentState.agentId).toBe('claude');
		});

		it('shows the endpoint and settings a queued owner will run with', () => {
			const { deps, controller } = busyController();
			const agentSettings = { ownerId: 'codex', schemaVersion: 1, values: { effort: 'high' } };
			const entry = switchingEntry('codex', {
				apiProviderId: 'provider-1',
				modelEndpointId: 'endpoint-1',
				permissionMode: 'plan',
				thinkingMode: 'high',
				agentSettings,
			});
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);

			controller.handleChatSwitchIfChanged('chat-1');

			expect(deps.agentState).toMatchObject({
				agentId: 'codex',
				permissionMode: 'plan',
				thinkingMode: 'high',
				agentSettings,
			});
			expect(deps.agentState.setModelSelection).toHaveBeenLastCalledWith(
				expect.objectContaining({ apiProviderId: 'provider-1', modelEndpointId: 'endpoint-1' }),
			);
		});

		it('rejects edits to a pick while a submission carrying it is in flight', async () => {
			const { deps, controller } = busyController();
			pickCodex(controller);
			await flushPromises();
			const queued = Promise.withResolvers<ReturnType<typeof queuedResponse>>();
			mockCreateQueuedInput.mockReturnValueOnce(queued.promise);
			deps.composerState.inputText = 'Carry the pick';
			const submission = controller.submitForChat('chat-1');
			await vi.waitFor(() => expect(mockCreateQueuedInput).toHaveBeenCalledOnce());

			expect(controller.executionSettingsLocked('chat-1')).toBe(true);
			controller.handlePermissionModeChange('plan');

			expect(controller.pendingAgentHandoff('chat-1')?.selection.permissionMode).toBe('default');
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'info',
				m.chat_notice_queued_agent_settings_locked(),
			);
			queued.resolve(queuedResponse());
			expect(await submission).toBe('accepted');
			expect(controller.pendingAgentHandoff('chat-1')).toBeNull();
		});

		it('rechecks the handoff folder when a run carrying it finds the project unavailable', async () => {
			const { deps, controller } = busyController();
			await pickRemoteClaude(controller);
			const idle = { ...deps.sessions.byId['chat-1'], isProcessing: false, processingPhase: null };
			deps.sessions.byId['chat-1'] = idle;
			deps.sessions.selectedChat = idle;
			deps.composerState.inputText = 'Run on the worker';
			mockRunChat.mockRejectedValueOnce(
				new ApiError(409, 'Synthetic unavailable project', 'PROJECT_UNAVAILABLE'),
			);

			expect(await controller.submitForChat('chat-1')).toBe('rejected');

			expect(deps.onProjectUnavailable).toHaveBeenCalledWith({
				kind: 'path',
				executorId: remoteExecutorId,
				projectPath: '/worker/project',
			});
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
		});

		it('defers a pick confirmed while a direct send is still being admitted', async () => {
			const { deps } = createDeps(createRunningChat());
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			controller.handleModelSelectionChange({
				executorId: remoteExecutorId,
				agentId: 'claude',
				modelValue: 'sonnet',
			});
			expect(controller.executorHandoff.target?.executorId).toBe(remoteExecutorId);
			const run = Promise.withResolvers<Awaited<ReturnType<typeof runChat>>>();
			mockRunChat.mockReturnValueOnce(run.promise);
			deps.composerState.inputText = 'Direct send';
			const submission = controller.submitForChat('chat-1');
			await vi.waitFor(() => expect(mockRunChat).toHaveBeenCalledOnce());

			await controller.executorHandoff.confirm('/worker/project');
			await vi.waitFor(() => expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull());

			expect(controller.pendingAgentHandoff('chat-1')?.request.target).toMatchObject({
				executorId: remoteExecutorId,
				projectPath: '/worker/project',
			});
			expect(mockHandoffChat).not.toHaveBeenCalled();
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
			run.resolve({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-run',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-08-04T00:00:00.000Z',
			});
			expect(await submission).toBe('accepted');
		});

		it.each([
			['ordinary', true],
			['offline', false],
			['revoked', false],
			['literal', true],
			['queued owner', true],
			['missing display agent', true],
			['empty', false],
		] as const)('agrees across Send, keyboard and controller for %s', async (scenario, ready) => {
			const queued = scenario === 'queued owner';
			const rename = scenario === 'missing display agent';
			const literal = scenario === 'literal';
			const text = rename ? '/rename New title' : literal ? '  echo test  ' : scenario === 'empty' ? '  ' : 'Hello';
			const executor = {
				...remoteExecutor,
				enabled: scenario !== 'revoked',
				availability: scenario === 'offline' || queued ? 'offline' as const : 'ready' as const,
			};
			const { deps, controller } = busyController({
				executorId: queued ? 'local' : remoteExecutorId,
				isProcessing: queued || rename,
			});
			if (queued) {
				const entry = switchingEntry('codex', { executorId: remoteExecutorId });
				deps.conversationUi.getExecutionControl.mockReturnValue(controlWithQueue({ entries: [entry] }));
				controller.reconcileDisplayedSelection();
				mockCreateQueuedInput.mockResolvedValue(queuedResponse());
			}
			if (literal || rename) {
				const metadata = deps.modelCatalog.getAgent('claude');
				if (!metadata) throw new Error('Missing fixture metadata');
				deps.modelCatalog.getAgent.mockImplementation(id => id === 'codex' ? null : {
					...metadata, executionPolicy: literal ? 'literal' : 'conversation',
				});
				if (rename) deps.agentState.agentId = 'codex';
			}
			deps.canSubmitToExecutor.mockImplementation(id =>
				id === 'local' || (executor.enabled && executor.availability === 'ready'),
			);
			mockRunChat.mockResolvedValue({
				success: true, commandType: 'agent-run', clientRequestId: 'req-1', chatId: 'chat-1',
				turnId: 'turn-1', status: 'accepted', acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			const submit = (steer: boolean) => {
				deps.composerState.inputText = text;
				return steer ? controller.submitComposerWithSteerPreference('chat-1') : controller.submitForChat('chat-1');
			};
			const onsubmit = vi.fn(() => submit(false));
			const onSteerPreferredSubmit = vi.fn(() => submit(true));
			for (const sendByShiftEnter of [false, true]) {
				const view = render(PromptComposerTestHost, {
					selectedExecutorId: queued ? 'local' : remoteExecutorId,
					executionExecutorId: remoteExecutorId,
					executionAgentId: queued || rename ? 'codex' : 'claude',
					missingAgentId: rename ? 'codex' : undefined,
					executionPolicy: literal ? 'literal' : 'conversation',
					executors: [localExecutor, executor],
					inheritsQueuedOwner: controller.inheritsQueuedOwner('chat-1'),
					sendByShiftEnter, onsubmit, onSteerPreferredSubmit,
				});
				const input = view.getByRole('textbox');
				await fireEvent.input(input, { target: { value: text } });
				const button = view.getByRole('button', { name: 'Send message' });
				expect(button.hasAttribute('disabled')).toBe(!ready);
				await fireEvent.keyDown(input, { key: 'Enter', shiftKey: !sendByShiftEnter });
				expect(onsubmit).not.toHaveBeenCalled();
				for (const action of ['click', 'enter', 'ctrl']) {
					if (action === 'click') await fireEvent.click(button);
					else await fireEvent.keyDown(input, {
						key: 'Enter', shiftKey: action === 'enter' && sendByShiftEnter, ctrlKey: action === 'ctrl',
					});
					const callback = action === 'ctrl' ? onSteerPreferredSubmit : onsubmit;
					expect(callback).toHaveBeenCalledTimes(ready ? 1 : 0);
					if (ready) expect(await callback.mock.results[0].value).toBe('accepted');
					callback.mockClear();
				}
				view.unmount();
			}
			for (const steer of [false, true]) expect(await submit(steer)).toBe(ready ? 'accepted' : 'no-op');
			if (rename) expect(deps.sessions.renameChat).toHaveBeenCalledTimes(8);
			if (literal) expect(mockRunChat).toHaveBeenCalledWith(expect.objectContaining({ command: text }));
			if (queued) expect(mockCreateQueuedInput).toHaveBeenCalledTimes(8);
		});

		it('drops the same-owner queue tail picked up during script preflight', async () => {
			const { deps, controller } = busyController();
			const tail = switchingEntry('claude');
			deps.conversationUi.getExecutionControl.mockReturnValue(controlWithQueue({ entries: [tail] }));
			const write = Promise.withResolvers<void>();
			trackScriptPolicyWrite('chat-1', write.promise);
			deps.composerState.inputText = 'next';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			const submission = controller.submitForChat('chat-1');
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			deps.conversationUi.getExecutionControl.mockReturnValue(emptyControl());
			write.resolve();
			expect(await submission).toBe('accepted');
			expect(mockCreateQueuedInput.mock.calls[0][0].expectedQueueDestination?.tailEntryId).toBeNull();
		});

		it.each(['run', 'queue'])('uses a transcript that loads during the settings wait for %s', async route => {
			const { deps } = createDeps(createRunningChat({ isProcessing: route === 'queue' }));
			const controller = new ConversationSessionController(deps);
			const settings = Promise.withResolvers<boolean>();
			vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValueOnce(settings.promise);
			deps.chatState.getCursorForChat.mockReturnValue({ transcriptViewId: '', lastOrdinal: 0 });
			deps.composerState.inputText = 'submit';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			mockRunChat.mockResolvedValueOnce({
				success: true, commandType: 'agent-run', clientRequestId: 'request', chatId: 'chat-1',
				turnId: 'turn', status: 'accepted', acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			const result = controller.submitForChat('chat-1');
			expect(deps.composerState.inputText).toBe('');
			deps.chatState.getCursorForChat.mockReturnValue({ transcriptViewId: 'loaded', lastOrdinal: 1 });
			settings.resolve(true);
			expect(await result).toBe('accepted');
			expect(route === 'run' ? mockRunChat : mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({ transcriptViewId: 'loaded' }),
			);
		});

		it.each([
			['run', false], ['queue', false], ['steer', false], ['run', true], ['queue', true],
		] as const)('rejects unloaded %s and recovers a later queue failure (wait=%s)', async (route, wait) => {
			const { deps } = createDeps(createRunningChat({ isProcessing: route !== 'run' }));
			const controller = new ConversationSessionController(deps);
			deps.chatState.getCursorForChat.mockReturnValue({ transcriptViewId: '', lastOrdinal: 0 });
			const text = route === 'steer' ? '/steer next' : 'submit';
			deps.composerState.inputText = text;
			const settings = Promise.withResolvers<boolean>();
			if (wait) vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValueOnce(settings.promise);
			const submission = controller.submitForChat('chat-1');
			settings.resolve(true);
			expect(await submission).toBe('rejected');
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1', 'error', 'Your message was not sent because this chat has not finished loading. Try again in a moment.',
			);
			expect(deps.composerState.inputText).toBe(text);
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			expect(mockSteerChat).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			deps.sessions.byId['chat-1'].isProcessing = true;
			deps.chatState.getCursorForChat.mockReturnValue({ transcriptViewId: 'loaded', lastOrdinal: 1 });
			deps.composerState.inputText = 'retry';
			mockCreateQueuedInput.mockRejectedValueOnce(new ApiError(400, 'Rejected'));
			expect(await controller.submitForChat('chat-1')).toBe('rejected');
			expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
			expect(deps.composerState.inputText).toBe('retry');
		});

		it('keeps the captured destination when /fork falls through to ordinary text', async () => {
			const { deps, controller } = busyController();
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex')] }),
			);
			deps.modelCatalog.supportsFork.mockReturnValueOnce(true).mockReturnValue(false);
			deps.composerState.inputText = '/fork next';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockCreateQueuedInput.mock.calls[0][0].expectedQueueDestination?.tailEntryId).toBe('entry-codex');
		});

		it.each([
			['run', false], ['queue', false], ['run', true], ['queue', true],
		] as const)('keeps submitted exclusions on the original chat during a held %s (evicted=%s)', async (route, evicted) => {
			const { deps } = createDeps(createRunningChat({ isProcessing: route === 'queue' }));
			const { registry, cache, chatId, transcriptViewId, output } = mountedTranscriptFixture();
			const chatState = new CurrentConversationPanelTranscript({
				panels: registry, getSelectedChatId: () => deps.sessions.selectedChatId,
			});
			try {
				const controller = new ConversationSessionController({ ...deps, chatState });
				const settings = Promise.withResolvers<boolean>();
				vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValueOnce(settings.promise);
				for (const [id, ordinal] of [[chatId, 2], ['other', 7]] as const) {
					registry.replaceResendCandidates(id, [ordinal, 9].map(n => ({
						ordinal: n, content: 'candidate', attachmentNames: [],
					})));
					registry.excludeResendCandidate(id, ordinal);
				}
				mockCreateQueuedInput.mockResolvedValue(queuedResponse());
				mockRunChat.mockResolvedValue({
					success: true, commandType: 'agent-run', clientRequestId: 'request', chatId,
					turnId: 'turn', status: 'accepted', acceptedAt: '2026-05-14T00:00:00.000Z',
				});
				deps.composerState.inputText = 'submit';
				if (evicted) {
					registry.reconcile([]);
					cache.remove(chatId);
					expect(chatState.getCursorForChat(chatId).transcriptViewId).toBe('');
					expect(registry.overlayFor(chatId)?.excludedResendOrdinals).toEqual([2]);
				}
				const submission = controller.submitForChat(chatId);
				if (evicted) cache.replace(chatId, transcriptViewId, [output(1)], 1, null);
				deps.sessions.selectedChatId = 'other';
				registry.excludeResendCandidate(chatId, 9);
				settings.resolve(true);
				expect(await submission).toBe('accepted');
				expect(route === 'run' ? mockRunChat : mockCreateQueuedInput).toHaveBeenCalledWith(
					expect.objectContaining({ chatId, transcriptViewId, excludedResendOrdinals: [2] }),
				);
				expect(registry.overlayFor(chatId)?.excludedResendOrdinals).toEqual([9]);
				expect(registry.overlayFor('other')?.excludedResendOrdinals).toEqual([7]);
			} finally {
				registry.destroy();
				cache.flush();
			}
		});

		it('queues a message behind a switch to an offline executor instead of dropping it', async () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('codex', { executorId: remoteExecutorId });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			deps.canSubmitToExecutor.mockImplementation((executorId) => executorId === 'local');
			controller.handleChatSwitchIfChanged('chat-1');
			expect(deps.agentState.executorId).toBe(remoteExecutorId);
			expect(controller.inheritsQueuedOwner('chat-1')).toBe(true);
			deps.composerState.inputText = 'Run when the worker is back';
			mockCreateQueuedInput.mockResolvedValueOnce(queuedResponse());

			expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('accepted');

			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({ content: 'Run when the worker is back' }),
			);
		});

		it('gates a pending return to the durable owner while the catalog is unvalidated', async () => {
			const { deps, controller, showCodexSwitch } = busyController();
			showCodexSwitch('queued');
			await controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'sonnet' });
			controller.reconcileDisplayedSelection();
			expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
			deps.modelCatalog.isValidated = false;
			deps.composerState.inputText = 'Synthetic return to durable owner';

			expect(await controller.submitForChat('chat-1')).toBe('no-op');
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Synthetic return to durable owner');
		});

		it('gates a queued message carrying a pick on the pick target executor', async () => {
			const { deps, controller } = busyController();
			await pickRemoteClaude(controller);
			controller.reconcileDisplayedSelection();
			deps.canSubmitToExecutor.mockImplementation((executorId) => executorId === 'local');
			deps.composerState.inputText = 'Needs the worker now';

			expect(controller.inheritsQueuedOwner('chat-1')).toBe(false);
			expect(await controller.submitForChat('chat-1')).toBe('no-op');
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Needs the worker now');
		});

		it('refreshes a queued model value when its executor catalog becomes available', () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('codex');
			entry.owner = {
				agentId: 'codex',
				executorId: 'remote',
				projectPath: '/repo',
				model: 'gpt-5.5',
				modelEndpointId: 'endpoint',
			};
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			controller.reconcileDisplayedSelection();
			expect(deps.agentState.model).toBe('gpt-5.5');

			deps.modelCatalog.selectionValueFor.mockReturnValue('endpoint/gpt-5.5');
			controller.reconcileDisplayedSelection();

			expect(deps.agentState.model).toBe('endpoint/gpt-5.5');
			expect(deps.agentState.modelEndpointId).toBe('endpoint');
			expect(controller.displayedSelection('chat-1')?.model).toBe('gpt-5.5');
		});

		it('keeps the displayed queued owner across equivalent queue updates', () => {
			const { deps, controller } = busyController();
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [switchingEntry('codex')] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');
			const applied = deps.agentState.setModelSelection.mock.calls.length;

			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({
					entries: [switchingEntry('codex'), { ...switchingEntry('codex'), id: 'entry-2' }],
				}),
			);
			controller.handleChatSwitchIfChanged('chat-1');

			expect(deps.agentState.setModelSelection).toHaveBeenCalledTimes(applied);
		});

		it('keeps a newer pick when a receipt for the same destination arrives', async () => {
			const { deps } = createDeps(createRunningChat({ isProcessing: true }));
			const conversationUi = new ConversationUiState();
			const controller = new ConversationSessionController({ ...deps, conversationUi });
			controller.handleChatSwitchIfChanged('chat-1');
			pickCodex(controller);
			await flushPromises();
			deps.composerState.inputText = 'Earlier uncertain handoff';
			mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));
			mockCreateQueuedInput.mockRejectedValueOnce(new TypeError('Synthetic connection loss'));
			expect(await controller.submitForChat('chat-1')).toBe('unknown');
			const handoffMessageId = mockCreateQueuedInput.mock.lastCall?.[0].clientMessageId;
			controller.handlePermissionModeChange('plan');
			const newer = controller.pendingAgentHandoff('chat-1');
			expect(newer?.request.target.permissionMode).toBe('plan');
			const entry = switchingEntry('codex');
			conversationUi.setExecutionControlFromLiveUpdate('chat-1', {
				...controlWithQueue({ entries: [{ ...entry, handoffMessageId }] }),
				version: 3,
			});
			expect(controller.pendingAgentHandoff('chat-1')).toBe(newer);
		});

		it('keeps the draft and attachments if the captured queue destination changes', async () => {
			const { deps, controller } = busyController();
			const entry = switchingEntry('codex', { projectPath: '/queued/project' });
			deps.conversationUi.getExecutionControl.mockReturnValue(
				controlWithQueue({ entries: [entry] }),
			);
			controller.handleChatSwitchIfChanged('chat-1');
			deps.composerState.inputText = 'Compose for the queued executor';
			const attachment = new File(['synthetic'], 'attachment.png', { type: 'image/png' });
			deps.composerState.images = [attachment];
			mockCreateQueuedInput.mockRejectedValueOnce(
				new ApiError(409, 'Queue destination changed', 'STALE_CHAT_OWNERSHIP'),
			);
			expect(await controller.submitForChat('chat-1')).toBe('rejected');
			expect(mockCreateQueuedInput).toHaveBeenCalledWith(
				expect.objectContaining({
					expectedAgentOwnershipEpoch: 'epoch-1',
					expectedQueueDestination: {
						agentId: 'codex',
						executorId: 'local',
						projectPath: '/queued/project',
						tailEntryId: entry.id,
					},
				}),
			);
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Compose for the queued executor');
			expect(deps.composerState.images).toEqual([attachment]);
			expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
		});
	});
});
