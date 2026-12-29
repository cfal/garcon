import {
	mockRunChat,
	mockSendPermissionDecision,
	permissionDecisionAccepted,
	flushPromises,
	createRunningChat,
	transientPermission,
	transientFeed,
	createDeps,
} from './conversation-session-fixture.js';
import { handlePermissionLifecycleFromBatch } from '$lib/chat/sync/handlers/permissions.js';
import { chat_loading_waiting_for_permission } from '$lib/paraglide/messages.js';
import { composerLoadingStatus } from '../composer-loading-status.js';
import { describe, expect, it, vi } from 'vitest';
import { runChat } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import {
	BashToolUseMessage,
	ExitPlanModeToolUseMessage,
	PermissionResolvedMessage,
	type ChatMessage,
} from '$shared/chat-types';
import type { ChatTransientControlAction } from '$shared/chat-transient-feed';
import type { CommandAcceptedResponse } from '$shared/chat-command-contracts';
import type { PendingPermissionRequest } from '$lib/types/chat';
import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import { ConversationUiState } from '../conversation-ui-state.svelte.js';

describe('ConversationSessionController', () => {
	it.each(['bypass', 'approve-edits'])(
		'retains %s plan approval until the durable executor admits input',
		async (choice) => {
			const executorId = '22222222-2222-4222-8222-222222222222';
			const { deps } = createDeps(createRunningChat({ executorId, permissionMode: 'plan' }));
			const request: PendingPermissionRequest = {
				permissionOccurrenceId: 'plan-exit-1',
				requestedTool: new ExitPlanModeToolUseMessage('', 'plan-1', 'Synthetic plan'),
			};
			deps.conversationUi.pendingPermissionRequests = [request];
			deps.conversationUi.previousPermissionMode = 'default';
			deps.agentState.permissionMode = 'plan';
			deps.agentState.executorId = 'local';
			deps.canSubmitToExecutor.mockImplementation((id) => id === 'local');
			const controller = new ConversationSessionController(deps);

			controller.handleExitPlanModeForChat(
				'chat-1',
				request.permissionOccurrenceId,
				choice,
				'Synthetic plan',
			);
			await flushPromises();

			expect(deps.canSubmitToExecutor).toHaveBeenCalledWith(executorId);
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.conversationUi.pendingPermissionRequests).toEqual([request]);
			expect(deps.conversationUi.previousPermissionMode).toBe('default');
			expect(deps.conversationUi.finishPlanModeForChat).not.toHaveBeenCalled();
			expect(deps.agentState.permissionMode).toBe('plan');
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining('Executor or model catalog is unavailable'),
			);

			deps.canSubmitToExecutor.mockReturnValue(true);
			deps.modelCatalog.isValidated = false;
			controller.handleExitPlanModeForChat(
				'chat-1', request.permissionOccurrenceId, choice, 'Synthetic plan',
			);
			await flushPromises();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.conversationUi.pendingPermissionRequests).toEqual([request]);
			deps.modelCatalog.isValidated = true;
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			controller.handleExitPlanModeForChat(
				'chat-1',
				request.permissionOccurrenceId,
				choice,
				'Synthetic plan',
			);
			await flushPromises();
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(deps.conversationUi.pendingPermissionRequests).toEqual([]);
			expect(deps.conversationUi.finishPlanModeForChat).toHaveBeenCalledWith('chat-1');
		},
	);

	it('resumes approved plans with the target chat settings', async () => {
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		const { deps } = createDeps(
			createRunningChat({
				model: 'configured-model',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
				agentSettings: {
					ownerId: 'claude',
					schemaVersion: 1,
					values: { thinkingMode: 'off' },
				},
			}),
		);
		deps.agentState.model = 'opus';
		deps.agentState.agentSettings = {
			ownerId: 'claude',
			schemaVersion: 1,
			values: { thinkingMode: 'auto' },
		};
		vi.mocked(deps.modelCatalog.selectionFor).mockReturnValue({
			model: 'resolved-model',
			apiProviderId: 'provider-1',
			modelEndpointId: 'endpoint-default',
			modelProtocol: 'openai-compatible',
		});
		const controller = new ConversationSessionController(deps);

		controller.handleExitPlanModeForChat(
			'chat-1',
			'plan-exit-1',
			'bypass',
			'Use the approved design.',
		);
		await flushPromises();

		expect(mockRunChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				permissionMode: 'bypassPermissions',
				model: 'resolved-model',
				apiProviderId: 'provider-1',
				modelEndpointId: 'endpoint-default',
				modelProtocol: 'openai-compatible',
				agentSettings: expect.objectContaining({ values: { thinkingMode: 'off' } }),
				expectedAgentId: 'claude',
				expectedAgentOwnershipEpoch: 'epoch-1',
			}),
		);
		expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('permissionConfirmation');
		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledExactlyOnceWith('chat-1');
		expect(deps.lifecycleForChat).toHaveBeenCalledWith('chat-1');
		expect(deps.lifecycle.beginTurn).toHaveBeenCalledWith('chat-1');
	});

	it.each(['selected', 'background'] as const)(
		'refreshes the chat list after a stale plan approval on a %s chat without retrying',
		async (visibility) => {
			const { deps } = createDeps(createRunningChat());
			if (visibility === 'background') {
				const other = createRunningChat({ id: 'chat-2' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
			}
			deps.composerState.inputText = 'Unsent draft';
			mockRunChat.mockRejectedValueOnce(
				new ApiError(409, 'Ownership changed', 'STALE_CHAT_OWNERSHIP'),
			);
			const controller = new ConversationSessionController(deps);

			controller.handleExitPlanModeForChat(
				'chat-1',
				'plan-exit-1',
				'bypass',
				'Use the approved design.',
			);

			await vi.waitFor(() =>
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				),
			);
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
			expect(deps.composerState.inputText).toBe('Unsent draft');
			expect(deps.agentState.permissionMode).toBe(
				visibility === 'selected' ? 'bypassPermissions' : 'default',
			);
		},
	);

	it('only warns when the delivery of a plan approval is uncertain', async () => {
		const { deps } = createDeps(createRunningChat());
		mockRunChat.mockRejectedValue(new TypeError('connection closed'));
		new ConversationSessionController(deps).handleExitPlanModeForChat(
			'chat-1', 'plan-exit-1', 'bypass', 'Use the approved design.',
		);
		await vi.waitFor(() => expect(deps.chatState.localNotices[0]).toMatchObject({ noticeType: 'warning' }));
		mockRunChat.mockReset();
	});

	it('leaves the chat list alone when a plan approval fails for another reason', async () => {
		const { deps } = createDeps(createRunningChat());
		mockRunChat.mockRejectedValueOnce(new ApiError(400, 'Unsupported', 'VALIDATION_FAILED'));

		new ConversationSessionController(deps).handleExitPlanModeForChat(
			'chat-1',
			'plan-exit-1',
			'bypass',
			'Use the approved design.',
		);

		await vi.waitFor(() =>
			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.any(String),
			),
		);
		expect(deps.sessions.quietRefreshChats).not.toHaveBeenCalled();
	});

	it('accepts a running reply after a permission arrives while idle', () => {
		const chatId = 'chat-1';
		const conversationUi = new ConversationUiState();
		const lifecycle = new ConversationLifecycleState();
		lifecycle.setCurrentChatId(chatId);
		const row = transientPermission('permission-1', 'run-1', 1);
		handlePermissionLifecycleFromBatch({ chatId, messages: [row.message] }, { conversationUi });
		conversationUi.setTransientFeedFromSnapshot(transientFeed([row], 1));
		const status = () =>
			composerLoadingStatus(chatId, lifecycle, conversationUi.pendingPermissionsFor(chatId));
		expect(lifecycle.phase).toBe('idle');
		expect(status()).toEqual({ text: chat_loading_waiting_for_permission(), canInterrupt: true });

		lifecycle.beginTurnFromReply(chatId);
		expect(status()?.text).toBe(chat_loading_waiting_for_permission());
		conversationUi.clearPendingPermissionsForChat(chatId);
		expect(status()).toEqual({ text: 'Processing', canInterrupt: true });
	});

	it.each(['HTTP', 'WebSocket'])(
		'clears permission waiting when %s settles first',
		async (first) => {
			const { deps } = createDeps(createRunningChat({ isProcessing: true }));
			const chatId = 'chat-1';
			const conversationUi = new ConversationUiState();
			const lifecycle = new ConversationLifecycleState();
			lifecycle.beginTurn(chatId);
			const base = { text: 'Processing', canInterrupt: true };
			const status = () =>
				composerLoadingStatus(chatId, lifecycle, conversationUi.pendingPermissionsFor(chatId));
			const deliver = (message: ChatMessage) =>
				handlePermissionLifecycleFromBatch(
					{ chatId, messages: [message] },
					{ conversationUi },
				);
			const controller = new ConversationSessionController({
				...deps,
				conversationUi,
				lifecycle,
				lifecycleForChat: () => lifecycle,
			});
			const expectResumed = () => {
				expect(conversationUi.pendingPermissionsFor(chatId)).toEqual([]);
				expect(status()).toMatchObject(base);
				expect(lifecycle.phase).toBe('running');
			};
			const row = transientPermission('permission-1', 'run-1', 1);
			deliver(row.message);
			expect(status()).toMatchObject(base);
			conversationUi.setTransientFeedFromSnapshot(transientFeed([row], 1));
			expect(status()).toMatchObject({ ...base, text: chat_loading_waiting_for_permission() });

			const response = Promise.withResolvers<CommandAcceptedResponse>();
			mockSendPermissionDecision.mockReturnValueOnce(response.promise);
			controller.handlePermissionDecisionForChat(chatId, row.permissionOccurrenceId, {
				allow: true,
			});
			expect(mockSendPermissionDecision).toHaveBeenCalledOnce();
			const resolved = new PermissionResolvedMessage(
				row.message.timestamp,
				row.permissionOccurrenceId,
				true,
			);
			if (first === 'WebSocket') {
				deliver(resolved);
				expectResumed();
			}
			response.resolve(permissionDecisionAccepted('decision-1'));
			await flushPromises();
			expectResumed();
			if (first === 'HTTP') {
				deliver(resolved);
				expectResumed();
			}
		},
	);

	it('routes reused permission ids to their exact controls and removes only completed occurrences', async () => {
		const firstResponse = Promise.withResolvers<CommandAcceptedResponse>();
		const secondResponse = Promise.withResolvers<CommandAcceptedResponse>();
		const firstControl = {
			serverInstanceId: 'server-1',
			chatId: 'chat-1',
			runId: 'run-1',
			permissionOccurrenceId: 'incarnation-1',
		} satisfies ChatTransientControlAction;
		const secondControl = {
			...firstControl,
			permissionOccurrenceId: 'incarnation-2',
		} satisfies ChatTransientControlAction;
		const { deps } = createDeps();
		deps.conversationUi.pendingPermissionRequests = [
			{
				permissionOccurrenceId: 'incarnation-1',
				requestedTool: new BashToolUseMessage('', 'tool-1', 'printf first'),
				control: firstControl,
			},
			{
				permissionOccurrenceId: 'incarnation-2',
				requestedTool: new BashToolUseMessage('', 'tool-2', 'printf second'),
				control: secondControl,
			},
		];
		mockSendPermissionDecision.mockImplementation(({ control }) => {
			if (control === firstControl) return firstResponse.promise;
			if (control === secondControl) return secondResponse.promise;
			throw new Error('Unexpected permission control');
		});
		const controller = new ConversationSessionController(deps);

		controller.handlePermissionDecisionForChat('chat-1', 'incarnation-1', { allow: true });
		controller.handlePermissionDecisionForChat('chat-1', 'incarnation-2', { allow: false });

		expect(mockSendPermissionDecision).toHaveBeenNthCalledWith(
			1,
			expect.objectContaining({
				permissionOccurrenceId: 'incarnation-1',
				control: firstControl,
				allow: true,
			}),
		);
		expect(mockSendPermissionDecision).toHaveBeenNthCalledWith(
			2,
			expect.objectContaining({
				permissionOccurrenceId: 'incarnation-2',
				control: secondControl,
				allow: false,
			}),
		);
		expect(deps.conversationUi.pendingPermissionRequests).toHaveLength(2);

		secondResponse.resolve(permissionDecisionAccepted('decision-2'));
		await flushPromises();
		expect(
			deps.conversationUi.pendingPermissionRequests.map(
				(request) => request.permissionOccurrenceId,
			),
		).toEqual(['incarnation-1']);

		firstResponse.resolve(permissionDecisionAccepted('decision-1'));
		await flushPromises();
		expect(deps.conversationUi.pendingPermissionRequests).toEqual([]);
	});

	it('does not recreate permission state when a decision settles after chat deletion', async () => {
		const response = Promise.withResolvers<CommandAcceptedResponse>();
		const control = {
			serverInstanceId: 'server-1',
			chatId: 'chat-1',
			runId: 'run-1',
			permissionOccurrenceId: 'permission-1',
		} satisfies ChatTransientControlAction;
		const { deps } = createDeps();
		deps.conversationUi.pendingPermissionRequests = [
			{
				permissionOccurrenceId: 'permission-1',
				requestedTool: new BashToolUseMessage('', 'tool-1', 'printf hello'),
				control,
			},
		];
		mockSendPermissionDecision.mockReturnValue(response.promise);
		const controller = new ConversationSessionController(deps);

		controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
		delete deps.sessions.byId['chat-1'];
		response.resolve(permissionDecisionAccepted('decision-1'));
		await flushPromises();

		expect(deps.conversationUi.updatePendingPermissionsForChat).not.toHaveBeenCalled();
		expect(deps.lifecycleForChat).not.toHaveBeenCalled();
	});

	describe('permission answer delivery', () => {
		const control = {
			serverInstanceId: 'server-1',
			chatId: 'chat-1',
			runId: 'run-1',
			permissionOccurrenceId: 'permission-1',
		} satisfies ChatTransientControlAction;

		function pendingPermissionController() {
			const { deps } = createDeps();
			deps.conversationUi.pendingPermissionRequests = [
				{
					permissionOccurrenceId: 'permission-1',
					requestedTool: new BashToolUseMessage('', 'tool-1', 'printf hello'),
					control,
				},
			];
			return { deps, controller: new ConversationSessionController(deps) };
		}

		it('retries a lost reply under the same request identity', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision
				.mockRejectedValueOnce(new TypeError('connection reset'))
				.mockResolvedValueOnce(permissionDecisionAccepted('decision-1'));

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			await vi.waitFor(() => expect(deps.conversationUi.pendingPermissionRequests).toEqual([]));

			expect(mockSendPermissionDecision).toHaveBeenCalledTimes(2);
			const [first, second] = mockSendPermissionDecision.mock.calls.map(([request]) => request);
			expect(second).toEqual(first);
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		});

		it.each([
			[
				'not sent while the executor is unavailable',
				new ApiError(503, 'not sent', 'PERMISSION_DECISION_NOT_DELIVERED', undefined, true),
				'your permission answer was not sent. Answer again once it reconnects.',
			],
			[
				'unconfirmed by the server',
				new ApiError(500, 'could not be confirmed', 'PERMISSION_DECISION_OUTCOME_UNKNOWN'),
				'Could not confirm whether your permission answer reached the agent.',
			],
		])('keeps the prompt and explains an answer %s', async (_label, error, notice) => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockRejectedValueOnce(error);

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: true });
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());

			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining(notice),
			);
			expect(mockSendPermissionDecision).toHaveBeenCalledOnce();
			expect(deps.conversationUi.pendingPermissionRequests).toHaveLength(1);
		});

		it('keeps a plan prompt whose denial was not sent', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockRejectedValueOnce(
				new ApiError(503, 'not sent', 'PERMISSION_DECISION_NOT_DELIVERED', undefined, true),
			);

			controller.handleExitPlanModeForChat('chat-1', 'permission-1', 'deny', 'Synthetic plan');
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());

			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining('Answer again once it reconnects.'),
			);
			expect(mockSendPermissionDecision).toHaveBeenCalledWith(
				expect.objectContaining({ control, allow: false, alwaysAllow: false }),
			);
			expect(deps.conversationUi.pendingPermissionRequests).toHaveLength(1);
		});

		it('removes a plan prompt once its denial is accepted', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockResolvedValueOnce(permissionDecisionAccepted('decision-1'));

			controller.handleExitPlanModeForChat('chat-1', 'permission-1', 'deny', 'Synthetic plan');

			await vi.waitFor(() => expect(deps.conversationUi.pendingPermissionRequests).toEqual([]));
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		});

		it('reports an unconfirmed answer after two lost replies', async () => {
			const { deps, controller } = pendingPermissionController();
			mockSendPermissionDecision.mockRejectedValue(new TypeError('connection reset'));

			controller.handlePermissionDecisionForChat('chat-1', 'permission-1', { allow: false });
			await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());

			expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
				'chat-1',
				'error',
				expect.stringContaining(
					'Could not confirm whether your permission answer reached the agent.',
				),
			);
			expect(mockSendPermissionDecision).toHaveBeenCalledTimes(2);
		});
	});

	it('does not recreate lifecycle state when plan approval settles after chat deletion', async () => {
		const response = Promise.withResolvers<Awaited<ReturnType<typeof runChat>>>();
		mockRunChat.mockReturnValue(response.promise);
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		controller.handleExitPlanModeForChat(
			'chat-1',
			'plan-exit-1',
			'bypass',
			'Use the approved design.',
		);
		delete deps.sessions.byId['chat-1'];
		response.resolve({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});
		await flushPromises();

		expect(deps.lifecycleForChat).not.toHaveBeenCalled();
		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
	});
});
