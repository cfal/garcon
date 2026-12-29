import {
	mockForkRunChat,
	mockSelfHandoffRunChat,
	mockGetChatExecutionControl,
	mockGetChatSnapshot,
	mockRunChat,
	mockHandoffChat,
	mockFreshSession,
	mockNativeSessionStatus,
	mockStartChat,
	mockSteerChat,
	mockUpdateChatModel,
	flushPromises,
	captureAnimationFrames,
	createRunningChat,
	createDraftStartup,
	emptyControl,
	transientPermission,
	transientFeed,
	chatSnapshot,
	controlWithQueue,
	mountedTranscriptFixture,
	createServerEntry,
	createDeps,
} from './conversation-session-fixture.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { describe, expect, it, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import ReconnectCoordinatorTestHost from '$lib/chat/sync/__tests__/ReconnectCoordinatorTestHost.svelte';
import type { WsMessageConsumer } from '$lib/ws/connection-types.js';
import {
	getChatMessages,
	freshSession,
	nativeSessionStatus,
	handoffChat,
	updateChatModel,
} from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { type ChatLoadMessagesOptions } from '$lib/chat/transcript/active-transcript-state.svelte.js';
import { AssistantMessage, type ChatMessage } from '$shared/chat-types';
import type { CompleteChatHistoryResponse } from '$shared/chat-view';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import { ConversationPanelRegistry, type ConversationPanelDescriptor } from '../conversation-panel-registry.svelte.js';
import { CurrentConversationPanelTranscript } from '../current-conversation-panel-transcript.js';
import type { ChatTransientFeedMutation } from '$shared/chat-transient-feed';
import type { AgentHandoffCommandResponse, NativeSessionStatus } from '$shared/chat-command-contracts';
import type { ChatSnapshotResponse } from '$shared/chat-snapshot';
import type { OptimisticUserInput } from '$lib/chat/transcript/optimistic-user-input.js';
import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import { ConversationUiState } from '../conversation-ui-state.svelte.js';
import { OverlayBackedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';

describe('ConversationSessionController', () => {
	const turnReplyActions = ['start', 'run', 'fork-run', 'self-handoff', 'plan approval'] as const;
	it.each(
		turnReplyActions.flatMap((action) =>
			(['terminal first', 'reply first', 'running first', 'duplicate reply'] as const).map(
				(order) => ({ action, order }),
			),
		),
	)('handles $order for $action without reviving an ended turn', async ({ action, order }) => {
		const source = createRunningChat({
			id: '123',
			...(action === 'start' ? { status: 'draft' } : {}),
		});
		const { deps, turnReplies } = createDeps(source);
		const state = new ConversationLifecycleState();
		deps.lifecycle.beginTurn.mockImplementation((chatId: string) =>
			state.beginTurnFromReply(chatId),
		);
		const request = Promise.withResolvers<string>();
		const release = Promise.withResolvers<void>();
		const settled = Promise.withResolvers<void>();
		const trackTurnReply = deps.trackTurnReply;
		deps.trackTurnReply = (chatId) => {
			const pending = trackTurnReply(chatId);
			return {
				...pending,
				dispose() {
					pending.dispose();
					settled.resolve();
				},
			};
		};
		const controller = new ConversationSessionController(deps);
		const turnId = 'synthetic-turn';
		const respond = async (chatId: string, clientRequestId: string | undefined) => {
			request.resolve(chatId);
			await release.promise;
			return {
				success: true as const,
				commandType: action,
				clientRequestId: clientRequestId ?? 'synthetic-request',
				chatId,
				turnId,
				status: order === 'duplicate reply' ? ('duplicate' as const) : ('accepted' as const),
				acceptedAt: '2026-05-14T00:00:00.000Z',
				chat: createServerEntry(chatId),
			};
		};
		let submission: Promise<unknown> | undefined;
		switch (action) {
			case 'start':
				deps.sessions.startupByChatId = { '123': createDraftStartup() };
				deps.composerState.inputText = 'Synthetic start';
				mockStartChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'run':
				deps.composerState.inputText = 'Synthetic run';
				mockRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'fork-run':
				deps.composerState.inputText = '/fork Synthetic prompt';
				mockForkRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'self-handoff':
				deps.composerState.inputText = '/handoff Synthetic prompt';
				mockSelfHandoffRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				submission = controller.submitForChat(source.id);
				break;
			case 'plan approval':
				mockRunChat.mockImplementationOnce(({ chatId, clientRequestId }) =>
					respond(chatId, clientRequestId),
				);
				controller.handleExitPlanModeForChat(source.id, 'permission', 'bypass', 'Synthetic plan');
				break;
		}
		const chatId = await request.promise;
		state.setCurrentChatId(chatId);
		const terminal = () => {
			turnReplies.recordTerminal(chatId, turnId);
			state.applyProcessingPhase(chatId, null);
		};
		if (order === 'terminal first') terminal();
		else turnReplies.recordTerminal(chatId, 'previous-turn');
		if (order === 'running first') state.applyProcessingPhase(chatId, 'running');

		release.resolve();
		await settled.promise;
		if (submission) await expect(submission).resolves.toBe('accepted');
		if (order === 'reply first' || order === 'running first') {
			expect(deps.lifecycle.beginTurn).toHaveBeenCalledExactlyOnceWith(chatId);
			expect(state.phase).toBe('running');
			terminal();
		} else {
			expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
		}
		expect(state.phase).toBe('idle');
		expect([...turnReplies.pendingChatIds()]).toEqual([]);
	});

	const binding = { agentOwnershipEpoch: 'epoch-1', transcriptViewId: 'view', sessionOrdinal: 7 };

	function createRecoveryFixture(chat = createRunningChat()) {
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);
		return { deps, controller, recovery: controller.recovery };
	}

	it('keeps the target stable across bulk changes and invalidates it on executor replacement', async () => {
		const { deps, recovery } = createRecoveryFixture(createRunningChat({ executorId: 'remote' }));
		const snapshot = new ExecutorsStore().get('local');
		if (!snapshot) throw new Error('Missing local executor fixture');
		const remote = { ...snapshot, id: 'remote', kind: 'remote' as const, instanceId: 'first' };
		const get = vi.fn<ExecutorsStore['get']>().mockReturnValue({
			...remote,
			bulk: { availability: 'connecting', lastError: null },
		});
		deps.canSubmitToExecutor.mockReturnValue(false);
		expect(recovery.target('view', { get })).toBeNull();
		expect(deps.canSubmitToExecutor).toHaveBeenCalledWith('remote');
		deps.canSubmitToExecutor.mockReturnValue(true);
		deps.modelCatalog.isValidated = false;
		expect(recovery.target('view', { get })).toBeNull();
		deps.modelCatalog.isValidated = true;
		const first = recovery.target('view', { get });
		expect(first).toMatchObject({ executorId: 'remote', instanceId: 'first' });
		expect(get).toHaveBeenCalledWith('remote');
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'unknown', binding });
		await recovery.check('chat-1', 'view');
		expect(recovery.menuAction('chat-1')).toBeDefined();
		const ready = { ...remote, bulk: { availability: 'ready' as const, lastError: null } };
		get.mockReturnValue(ready);
		const connected = recovery.target('view', { get });
		expect(connected).toEqual(first);
		get.mockReturnValue({ ...ready, instanceId: 'replacement' });
		expect(recovery.target('view', { get })).not.toEqual(connected);
	});

	it('preserves confirmation across failed and matching rechecks, then cancels on a new ordinal', async () => {
		const { recovery } = createRecoveryFixture();
		mockNativeSessionStatus
			.mockResolvedValueOnce({ availability: 'missing', binding })
			.mockRejectedValueOnce(new Error('Transient failure'))
			.mockResolvedValueOnce({ availability: 'present', binding: { ...binding } })
			.mockResolvedValueOnce({
				availability: 'present',
				binding: { ...binding, sessionOrdinal: 8 },
			});
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		expect(recovery.confirming).toBe(true);
		await recovery.check('chat-1', 'view');
		expect(recovery.confirming).toBe(true);
		await recovery.check('chat-1', 'view');
		expect(recovery.confirming).toBe(true);
		await recovery.check('chat-1', 'view');
		expect(recovery.confirming).toBe(false);
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
	});

	it('withdraws native recovery confirmation when only catalog validation is lost', async () => {
		const { deps, recovery } = createRecoveryFixture();
		deps.canSubmitToExecutor.mockReturnValue(true);
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'missing', binding });
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		expect(recovery.confirming).toBe(true);

		deps.modelCatalog.isValidated = false;
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		recovery.cancelIfIneligible();
		expect(recovery.confirming).toBe(false);
		deps.modelCatalog.isValidated = true;
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
	});

	it('withdraws manual recovery immediately on selection or owner change', async () => {
		const { deps, recovery } = createRecoveryFixture();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'missing', binding });
		await recovery.check('chat-1', 'view');
		expect(recovery.menuAction('chat-1')).toBeDefined();
		deps.sessions.selectedChatId = 'chat-2';
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		deps.sessions.selectedChatId = 'chat-1';
		deps.sessions.byId['chat-1'].agentOwnershipEpoch = 'epoch-2';
		expect(recovery.menuAction('chat-1')).toBeUndefined();
	});

	it('dismisses a confirmation permanently when a queued pause interrupts eligibility', async () => {
		const { deps, recovery } = createRecoveryFixture();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'present', binding });
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		expect(recovery.confirming).toBe(true);
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue({
				pause: { kind: 'manual', id: 'pause', pausedAt: '2026-01-01T00:00:00.000Z' },
			}),
		);
		recovery.cancelIfIneligible();
		deps.conversationUi.getExecutionControl.mockReturnValue(null);
		expect(recovery.confirming).toBe(false);
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
	});

	it('commits confirmed recovery once and reconciles the same chat without sending the draft', async () => {
		const { deps, recovery } = createRecoveryFixture();
		const pending = Promise.withResolvers<AgentHandoffCommandResponse>();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'missing', binding });
		mockFreshSession.mockReturnValueOnce(pending.promise);
		deps.composerState.inputText = 'Synthetic unsent draft';
		const images = deps.composerState.images;
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		expect(freshSession).not.toHaveBeenCalled();
		recovery.confirm();
		recovery.confirm();
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		expect(freshSession).toHaveBeenCalledOnce();
		expect(freshSession).toHaveBeenCalledWith({
			chatId: 'chat-1',
			clientRequestId: expect.any(String),
			binding,
		});
		const chat = { ...createServerEntry('chat-1'), agentOwnershipEpoch: 'epoch-2' };
		pending.resolve({ success: true, chatId: 'chat-1', chat });
		await vi.waitFor(() =>
			expect(deps.sessions.reconcileAcceptedHandoffProjection).toHaveBeenCalledWith(chat),
		);
		expect(deps.sessions.byId['chat-1'].agentOwnershipEpoch).toBe('epoch-2');
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		expect(deps.composerState.inputText).toBe('Synthetic unsent draft');
		expect(deps.composerState.images).toBe(images);
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('defers checks after a remount until the original recovery admission settles', async () => {
		const { controller, recovery } = createRecoveryFixture();
		const executors = new ExecutorsStore();
		const pending = Promise.withResolvers<AgentHandoffCommandResponse>();
		mockNativeSessionStatus
			.mockResolvedValueOnce({ availability: 'missing', binding })
			.mockResolvedValueOnce({ availability: 'present', binding });
		mockFreshSession.mockReturnValueOnce(pending.promise);
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		recovery.confirm();
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
		recovery.clear();
		expect(recovery.target('view', executors)).toBeNull();
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		pending.reject(new Error('Synthetic interrupted recovery'));
		await vi.waitFor(() => expect(controller.isDirectAdmissionPending('chat-1')).toBe(false));
		expect(recovery.target('view', executors)).toMatchObject({
			chatId: 'chat-1',
			epoch: 'epoch-1',
		});
		expect(nativeSessionStatus).toHaveBeenCalledOnce();
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledTimes(2);
		expect(recovery.menuAction('chat-1')).toBeDefined();
	});

	it('requires confirmation for manual recovery and rejects stale confirmations', async () => {
		const { recovery } = createRecoveryFixture();
		mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'unknown', binding });
		await recovery.check('chat-1', 'view');
		const choose = recovery.menuAction('chat-1');
		choose?.();
		expect(recovery.confirming).toBe(true);
		recovery.cancel();
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
		choose?.();
		recovery.clear();
		recovery.confirm();
		expect(freshSession).not.toHaveBeenCalled();
	});

	it('refreshes an uncertain manual recovery without retrying the mutation', async () => {
		const { deps, recovery } = createRecoveryFixture();
		const probe = Promise.withResolvers<NativeSessionStatus>();
		const pending = Promise.withResolvers<AgentHandoffCommandResponse>();
		mockNativeSessionStatus
			.mockResolvedValueOnce({ availability: 'present', binding })
			.mockReturnValueOnce(probe.promise)
			.mockResolvedValueOnce({ availability: 'unknown', binding: null });
		mockFreshSession.mockReturnValueOnce(pending.promise);
		await recovery.check('chat-1', 'view');
		recovery.menuAction('chat-1')?.();
		const stale = recovery.check('chat-1', 'view');
		recovery.confirm();
		expect(mockNativeSessionStatus.mock.calls[1][1].aborted).toBe(true);
		probe.resolve({ availability: 'missing', binding });
		await stale;
		await recovery.check('chat-1', 'view');
		expect(nativeSessionStatus).toHaveBeenCalledTimes(2);
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		pending.reject(new Error('Synthetic connection failure'));
		await vi.waitFor(() => expect(nativeSessionStatus).toHaveBeenCalledTimes(3));
		expect(recovery.menuAction('chat-1')).toBeUndefined();
		expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled();
		expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
		expect(freshSession).toHaveBeenCalledOnce();
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it.each(['submitForChat', 'submitComposerWithSteerPreference'] as const)(
		'tries the existing session through %s when the native transcript was not found',
		async (submit) => {
			const { deps, controller, recovery } = createRecoveryFixture();
			mockNativeSessionStatus.mockResolvedValueOnce({ availability: 'missing', binding });
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			deps.composerState.inputText = 'Synthetic pending input';
			const images = deps.composerState.images;
			await recovery.check('chat-1', 'view');
			expect(recovery.menuAction('chat-1')).toBeDefined();
			expect(deps.composerState.inputText).toBe('Synthetic pending input');
			expect(deps.composerState.images).toBe(images);
			expect(await controller[submit]('chat-1')).toBe('accepted');
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(mockRunChat.mock.calls[0][0]).toMatchObject({
				chatId: 'chat-1',
				command: 'Synthetic pending input',
			});
			expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('handoff');
			expect(freshSession).not.toHaveBeenCalled();
		},
	);

	it('cancels and discards a late session result when leaving the chat', async () => {
		const { recovery } = createRecoveryFixture();
		const response = Promise.withResolvers<NativeSessionStatus>();
		mockNativeSessionStatus.mockReturnValueOnce(response.promise);
		const pending = recovery.check('chat-1', 'view');
		recovery.clear();
		expect(mockNativeSessionStatus.mock.calls.at(-1)?.[1].aborted).toBe(true);
		response.resolve({ availability: 'missing', binding });
		await pending;
		expect(recovery.menuAction('chat-1')).toBeUndefined();
	});

	it('requires a validated destination catalog for handoff even when the executor is ready', () => {
		const { deps } = createDeps();
		deps.modelCatalog.isValidated = false;
		const controller = new ConversationSessionController(deps);
		void controller.executorHandoff.ask('chat-1', 'local', '/workspace/project', {
			agentId: 'claude', model: 'sonnet', apiProviderId: null, modelEndpointId: null, modelProtocol: null,
		});
		expect(controller.executorHandoff.canConfirm).toBe(false);
		deps.modelCatalog.isValidated = true;
		expect(controller.executorHandoff.canConfirm).toBe(true);
		controller.executorHandoff.cancel();
	});

	it('permits literal executor selections only for drafts, even when the initial model is available', () => {
		const { deps } = createDeps();
		const metadata = deps.modelCatalog.getAgent('claude')!;
		deps.modelCatalog.getAgent.mockReturnValue({ ...metadata, executionPolicy: 'literal' });
		const controller = new ConversationSessionController(deps);
		void controller.executorHandoff.ask('chat-1', 'local', '/workspace/project', {
			agentId: 'claude',
			model: 'opus',
			apiProviderId: null,
			modelEndpointId: null,
			modelProtocol: null,
		});
		expect(controller.executorHandoff.canConfirm).toBe(false);
		deps.sessions.isDraft.mockReturnValue(true);
		expect(controller.executorHandoff.canConfirm).toBe(true);
		controller.executorHandoff.cancel();
	});

	it('preserves saved remote settings while its catalog is empty and fences every submit route', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const { deps } = createDeps(
			createRunningChat({ executorId, permissionMode: 'manualBypass', thinkingMode: 'high' }),
		);
		deps.modelCatalog.getPermissionModes.mockReturnValue([]);
		deps.modelCatalog.getThinkingModes.mockReturnValue([]);
		deps.canSubmitToExecutor.mockReturnValue(false);
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		expect(deps.agentState.executorId).toBe(executorId);
		expect(deps.agentState.permissionMode).toBe('manualBypass');
		expect(deps.agentState.thinkingMode).toBe('high');
		deps.composerState.inputText = 'Synthetic remote prompt';
		expect(await controller.submitForChat('chat-1')).toBe('no-op');
		expect(await controller.submitComposerWithSteerPreference('chat-1')).toBe('no-op');
		expect(deps.canSubmitToExecutor).toHaveBeenCalledWith(executorId);
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('marks an unread chat read immediately when selected', () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.readReceiptOutbox.enqueue).toHaveBeenCalledWith(
			'chat-1',
			'2026-03-27T08:00:00.000Z',
		);
		expect(deps.sessions.patchLastReadAt).toHaveBeenCalledWith(
			'chat-1',
			'2026-03-27T08:00:00.000Z',
		);
	});

	it('retries an initial route selection after its chat record hydrates', () => {
		const { deps } = createDeps();
		const chat = deps.sessions.byId['chat-1'];
		deps.sessions.byId = {};
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitchIfChanged('chat-1');
		expect(deps.chatState.loadMessages).not.toHaveBeenCalled();

		deps.sessions.byId['chat-1'] = chat;
		controller.handleChatSwitchIfChanged('chat-1');

		expect(deps.chatState.loadMessages).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 0,
			purpose: 'activation',
		});
	});

	it('persists the latest composer text before restoring the next chat draft', () => {
		const { deps } = createDeps();
		deps.sessions.byId['chat-2'] = createRunningChat({ id: 'chat-2' });
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitchIfChanged('chat-1');
		deps.composerState.inputText = 'unfinished thought';
		controller.handleChatSwitchIfChanged('chat-2');

		expect(deps.composerState.saveDraft).toHaveBeenCalledWith('chat-1');
		expect(deps.composerState.saveDraft.mock.invocationCallOrder[0]).toBeLessThan(
			deps.composerState.restoreDraft.mock.invocationCallOrder.at(-1) ?? Number.MAX_SAFE_INTEGER,
		);
	});

	it.each([true, false])(
		'follows external ownership without reversing handoff (effect flushed: %s)',
		async (flushEffect) => {
			const { deps } = createDeps(createRunningChat({ executorId: 'local', model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			await flushPromises();
			deps.chatState.activateChat.mockClear();
			deps.composerState.restoreDraft.mockClear();
			deps.composerState.inputText = 'Continue after the external executor move';
			const changed = {
				...deps.sessions.selectedChat,
				executorId: '22222222-2222-4222-8222-222222222222',
				projectPath: '/worker/project',
				agentOwnershipEpoch: 'epoch-2',
			};
			deps.sessions.byId['chat-1'] = changed;
			deps.sessions.selectedChat = changed;
			if (flushEffect) controller.handleChatSwitchIfChanged('chat-1');
			expect(deps.composerState.inputText).toBe('Continue after the external executor move');
			expect(deps.chatState.activateChat).not.toHaveBeenCalled();
			expect(deps.composerState.restoreDraft).not.toHaveBeenCalled();
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});

			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockRunChat).toHaveBeenCalledOnce();
			expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('handoff');
			expect(deps.agentState.executorId).toBe(changed.executorId);
			expect(deps.agentState.projectPath).toBe(changed.projectPath);
		},
	);

	it('uses the durable remote catalog for slash commands even before activation', async () => {
		const executorId = '22222222-2222-4222-8222-222222222222';
		const { deps } = createDeps(createRunningChat({ executorId, model: 'sonnet' }));
		const localCatalog = { ...deps.modelCatalog, supportsSteering: vi.fn(() => false) };
		const remoteCatalog = { ...deps.modelCatalog, supportsSteering: vi.fn(() => true) };
		const controller = new ConversationSessionController({
			...deps,
			get modelCatalog() {
				return deps.agentState.executorId === 'local' ? localCatalog : remoteCatalog;
			},
			modelCatalogForExecutor: (id) => (id === 'local' ? localCatalog : remoteCatalog),
		});
		mockSteerChat.mockResolvedValue({
			success: true,
			commandType: 'steer',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
		});

		deps.composerState.inputText = '/steer Before activation';
		expect(await controller.submitForChat('chat-1')).toBe('accepted');
		controller.handleChatSwitchIfChanged('chat-1');
		await flushPromises();
		deps.composerState.inputText = '/steer After activation';
		expect(await controller.submitForChat('chat-1')).toBe('accepted');
		expect(mockSteerChat).toHaveBeenCalledTimes(2);
		expect(localCatalog.supportsSteering).not.toHaveBeenCalled();
		expect(remoteCatalog.supportsSteering).toHaveBeenCalledTimes(2);
	});

	it('keeps the updated same-executor folder when changing agent', async () => {
		const { deps } = createDeps(
			createRunningChat({ projectPath: '/workspace/old', model: 'sonnet' }),
		);
		const controller = new ConversationSessionController(deps);
		controller.handleChatSwitchIfChanged('chat-1');
		await flushPromises();
		const changed = { ...deps.sessions.selectedChat, projectPath: '/workspace/new' };
		deps.sessions.selectedChat = changed;
		deps.sessions.byId['chat-1'] = changed;
		mockHandoffChat.mockImplementationOnce(async (input) => ({
			success: true,
			chatId: input.chatId,
			chat: {
				...createServerEntry(input.chatId),
				...input.handoff.target,
				projectPath: changed.projectPath,
				agentOwnershipEpoch: 'epoch-target',
			},
		}));
		controller.handleChatSwitchIfChanged('chat-1');
		controller.handleModelSelectionChange({
			executorId: 'local',
			agentId: 'codex',
			modelValue: 'gpt-5.5',
		});
		await flushPromises();
		mockRunChat.mockResolvedValueOnce({
			success: true,
			commandType: 'agent-run',
			clientRequestId: 'req-1',
			chatId: 'chat-1',
			turnId: 'turn-1',
			status: 'accepted',
			acceptedAt: '2026-05-14T00:00:00.000Z',
			chat: {
				...createServerEntry('chat-1'),
				agentId: 'codex',
				model: 'gpt-5.5',
				projectPath: changed.projectPath,
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			},
		});

		deps.composerState.inputText = 'Use the new agent here';
		expect(await controller.submitForChat('chat-1')).toBe('accepted');
		expect(mockHandoffChat.mock.calls[0][0].handoff.target).not.toHaveProperty('projectPath');
		expect(deps.agentState.projectPath).toBe('/workspace/new');
	});

	it.each(['stay', 'chat switch', 'deselection', 'reload'])(
		'preserves committed agent choices after leaving the chat: %s',
		async (leave) => {
			const { deps } = createDeps(
				createRunningChat({ projectPath: '/workspace/old', model: 'sonnet' }),
			);
			let controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			await flushPromises();
			controller.handleModelSelectionChange({
				executorId: 'local',
				agentId: 'codex',
				modelValue: 'gpt-5.5',
			});
			await flushPromises();
			const changed = { ...deps.sessions.selectedChat, projectPath: '/workspace/new' };
			deps.sessions.selectedChat = changed;
			deps.sessions.byId['chat-1'] = changed;
			if (leave === 'reload') {
				controller = new ConversationSessionController(deps);
				controller.handleChatSwitchIfChanged('chat-1');
				await flushPromises();
			} else if (leave !== 'stay') {
				const other = createRunningChat({ id: 'chat-2', model: 'sonnet' });
				deps.sessions.byId[other.id] = other;
				deps.sessions.selectedChatId = other.id;
				deps.sessions.selectedChat = other;
				controller.handleChatSwitchIfChanged(leave === 'deselection' ? null : other.id);
				deps.sessions.selectedChatId = 'chat-1';
				deps.sessions.selectedChat = changed;
				controller.handleChatSwitchIfChanged('chat-1');
			}
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
				chat: {
					...createServerEntry('chat-1'),
					agentId: 'codex',
					model: 'gpt-5.5',
					projectPath: changed.projectPath,
					agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
				},
			});
			deps.composerState.inputText = 'Use the new agent here';
			expect(await controller.submitForChat('chat-1')).toBe('accepted');
			expect(mockRunChat.mock.calls[0][0].handoff).toBeUndefined();
			expect(mockHandoffChat).toHaveBeenCalledOnce();
			expect(deps.agentState.agentId).toBe('codex');
			expect(deps.agentState.projectPath).toBe('/workspace/new');
		},
	);

	it.each([false, true])(
		'drops an implicit location after an external executor move (restored: %s)',
		async (restore) => {
			const { deps } = createDeps(
				createRunningChat({ executorId: 'local', projectPath: '/workspace/old', model: 'sonnet' }),
			);
			let controller = new ConversationSessionController(deps);
			controller.handleChatSwitchIfChanged('chat-1');
			await flushPromises();
			controller.handleModelSelectionChange({
				executorId: 'local',
				agentId: 'codex',
				modelValue: 'gpt-5.5',
			});
			await flushPromises();
			const changed = {
				...deps.sessions.selectedChat,
				executorId: '22222222-2222-4222-8222-222222222222',
				projectPath: '/worker/project',
				agentOwnershipEpoch: 'epoch-2',
				agentId: 'claude',
				agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
			};
			deps.sessions.selectedChat = changed;
			deps.sessions.byId['chat-1'] = changed;
			if (restore) {
				controller = new ConversationSessionController(deps);
				controller.handleChatSwitchIfChanged('chat-1');
				await flushPromises();
			}
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'req-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			deps.composerState.inputText = 'Continue on the moved chat';
			expect(await controller.submitForChat('chat-1')).toBe(
				'accepted',
			);
			expect(mockRunChat.mock.calls[0][0]).not.toHaveProperty('handoff');
			expect(deps.agentState).toMatchObject({
				agentId: 'claude',
				executorId: changed.executorId,
				projectPath: changed.projectPath,
			});
		},
	);

	it('does not enqueue a read receipt when the chat is already fully read', () => {
		const chat = createRunningChat({
			lastReadAt: '2026-03-27T08:00:00.000Z',
			isUnread: false,
		});
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.readReceiptOutbox.enqueue).not.toHaveBeenCalled();
		expect(deps.sessions.patchLastReadAt).not.toHaveBeenCalled();
	});

	it('does not mirror selected processing into lifecycle on switch', () => {
		const chat = createRunningChat({ isProcessing: true });
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.lifecycle.beginTurn).not.toHaveBeenCalled();
	});

	it('does not enqueue a second read receipt after chat load when the optimistic mark already applied', async () => {
		const chat = createRunningChat({
			lastReadAt: '2026-03-27T08:00:00.000Z',
			isUnread: false,
		});
		const { deps } = createDeps(chat);
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([]);
		const controller = new ConversationSessionController(deps);

		await controller.loadChat('chat-1');

		expect(deps.readReceiptOutbox.enqueue).not.toHaveBeenCalled();
		expect(deps.sessions.patchLastReadAt).not.toHaveBeenCalled();
	});

	it('retries a panel through its shared snapshot loader without using the selected projection', async () => {
		const { deps } = createDeps();
		deps.sessions.selectedChatId = 'chat-2';
		const panelTranscript = new OverlayBackedTranscript();
		panelTranscript.activateChat('chat-1');
		const panelLoad = vi.spyOn(panelTranscript, 'loadMessages').mockResolvedValue([]);
		const loadPanelSnapshot = vi.fn(async (options: ChatLoadMessagesOptions) => {
			await panelTranscript.loadMessages('chat-1', options);
			return true;
		});
		const markValidated = vi.spyOn(panelTranscript.transcriptCache, 'markValidated');
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([]);
		const controller = new ConversationSessionController(deps);

		await controller.loadPanelChat('chat-1', panelTranscript, loadPanelSnapshot, { force: true });

		expect(loadPanelSnapshot).toHaveBeenCalledWith({
			minimumLimit: 0,
			purpose: 'activation',
			force: true,
		});
		expect(panelLoad).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 0,
			purpose: 'activation',
			force: true,
		});
		expect(markValidated).not.toHaveBeenCalled();
		expect(deps.chatState.loadMessages).not.toHaveBeenCalled();
		expect(deps.scrollToBottom).not.toHaveBeenCalled();
	});

	it('does not validate an incomplete snapshot when its last panel is hidden during refresh', async () => {
		const { deps } = createDeps();
		const cache = new ChatTranscriptCache({ limit: 100 });
		const lifecycle = new ConversationLifecycleState();
		lifecycle.setCurrentChatId('chat-1');
		const registry = new ConversationPanelRegistry({
			cache,
			overlays: new ConversationTranscriptOverlayStore(),
			lifecycle: { forChat: () => lifecycle, remove: () => {} },
			getSelectedChatId: () => 'chat-1',
			getComposerAnchorSurfaceId: () => 'chat-view:window-left',
		});
		const selected = new CurrentConversationPanelTranscript({
			panels: registry,
			getSelectedChatId: () => 'chat-1',
		});
		const controller = new ConversationSessionController({ ...deps, chatState: selected });
		const page = (lastOrdinal: number): CompleteChatHistoryResponse => ({
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			historyState: { kind: 'complete' },
			messages: Array.from({ length: lastOrdinal }, (_, index) => ({
				ordinal: index + 1,
				message: new AssistantMessage(
					'2026-01-01T00:00:00.000Z',
					`Synthetic response ${index + 1}`,
				),
			})),
			lastOrdinal,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: lastOrdinal,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		const snapshot = Promise.withResolvers<CompleteChatHistoryResponse>();
		const refresh = Promise.withResolvers<CompleteChatHistoryResponse>();
		vi.mocked(getChatMessages)
			.mockReset()
			.mockResolvedValue(page(3))
			.mockReturnValueOnce(snapshot.promise)
			.mockReturnValueOnce(refresh.promise);
		const panel = {
			chatId: 'chat-1',
			surfaceId: 'chat-view:window-left',
			presentation: 'window-left',
			windowId: 'window-left',
			snapshotAdmission: 'admitted',
		} satisfies ConversationPanelDescriptor;
		registry.reconcile([panel]);
		const markValidated = vi.spyOn(cache, 'markValidated');
		const load = controller.loadChat('chat-1', { restoreBottom: false });
		try {
			expect(
				selected.applyMessages('chat-1', 'generation-1', page(3).messages.slice(-1), 3, 3),
			).toBe('gap-detected');
			snapshot.resolve(page(2));
			await vi.waitFor(() => expect(getChatMessages).toHaveBeenCalledTimes(2));
			registry.reconcile([]);
			refresh.resolve(page(3));
			await load;
			expect(markValidated).not.toHaveBeenCalled();
			expect(cache.readAppliedCursor('chat-1')).toMatchObject({ lastOrdinal: 2, stale: true });
			registry.reconcile([panel]);
			await registry.loadChatSnapshot('chat-1');
			expect(getChatMessages).toHaveBeenCalledTimes(3);
			expect(cache.readAppliedCursor('chat-1')).toMatchObject({ lastOrdinal: 3, stale: false });
		} finally {
			snapshot.resolve(page(2));
			refresh.resolve(page(3));
			await load;
			markValidated.mockRestore();
			registry.destroy();
			cache.flush();
			vi.mocked(getChatMessages).mockReset();
		}
	});

	it('restores a selected chat live permission capability with its initial snapshot', async () => {
		const permission = transientPermission('permission-live', 'run-live', 28);
		mockGetChatSnapshot.mockResolvedValue(
			chatSnapshot(transientFeed([permission], 1), [{ ordinal: 28, message: permission.message }]),
		);
		const conversationUi = new ConversationUiState();
		conversationUi.activateTransientFeed('chat-1');
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.chatState.loadMessages = vi.fn(async () => {
			deps.chatState.chatMessages = [permission.message];
			return [permission.message];
		});
		const controller = new ConversationSessionController({ ...deps, conversationUi });

		await controller.loadChat('chat-1');

		expect(deps.chatState.chatMessages).toEqual([permission.message]);
		expect(mockGetChatSnapshot).toHaveBeenCalledWith('chat-1', 1);
		expect(conversationUi.pendingPermissionRequests).toMatchObject([
			{
				permissionOccurrenceId: 'permission-live',
				chatId: 'chat-1',
				control: {
					serverInstanceId: 'server-instance-test',
					chatId: 'chat-1',
					runId: 'run-live',
					permissionOccurrenceId: 'permission-live',
				},
				transcript: { transcriptViewId: 'generation-1', afterOrdinal: 28 },
			},
		]);
	});

	it('validates a selected snapshot against the shared cursor after its load target changes', async () => {
		const permission = transientPermission('permission-panel', 'run-panel', 28);
		mockGetChatSnapshot.mockResolvedValue(
			chatSnapshot(transientFeed([permission], 1), [{ ordinal: 28, message: permission.message }]),
		);
		const conversationUi = new ConversationUiState();
		conversationUi.activateTransientFeed('chat-1');
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.chatState.getCursorForChat.mockReturnValue({
			transcriptViewId: 'fallback-generation',
			lastOrdinal: 0,
		});
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([permission.message]);
		const controller = new ConversationSessionController({ ...deps, conversationUi });

		await controller.loadChat('chat-1');

		expect(deps.chatState.transcriptCache.readAppliedCursor).toHaveBeenCalledWith('chat-1');
		expect(conversationUi.pendingPermissionRequests).toMatchObject([
			{
				permissionOccurrenceId: 'permission-panel',
				chatId: 'chat-1',
				transcript: { transcriptViewId: 'generation-1', afterOrdinal: 28 },
			},
		]);
	});

	it('does not let a delayed initial snapshot overwrite a newer live transient mutation', async () => {
		const initialPermission = transientPermission('permission-initial', 'run-live', 28);
		const newerPermission = transientPermission('permission-newer', 'run-live', 29);
		const delayedSnapshot = Promise.withResolvers<ChatSnapshotResponse>();
		mockGetChatSnapshot.mockReturnValue(delayedSnapshot.promise);
		const conversationUi = new ConversationUiState();
		conversationUi.activateTransientFeed('chat-1');
		expect(
			conversationUi.setTransientFeedFromSnapshot(transientFeed([initialPermission], 1)),
		).toMatchObject({ kind: 'applied' });
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([initialPermission.message]);
		const controller = new ConversationSessionController({ ...deps, conversationUi });

		const load = controller.loadChat('chat-1');
		await flushPromises();
		const mutation: ChatTransientFeedMutation = {
			serverInstanceId: 'server-instance-test',
			chatId: 'chat-1',
			transcriptViewId: 'generation-1',
			transientRevision: 2,
			mutation: { kind: 'upsert', row: newerPermission },
		};
		expect(conversationUi.applyTransientFeedMutation(mutation)).toMatchObject({ kind: 'applied' });
		delayedSnapshot.resolve(
			chatSnapshot(transientFeed([initialPermission], 1), [
				{ ordinal: 28, message: initialPermission.message },
			]),
		);
		await load;

		expect(conversationUi.getTransientFeed('chat-1')).toMatchObject({
			transientRevision: 2,
			rows: [
				{ permissionOccurrenceId: 'permission-initial' },
				{ permissionOccurrenceId: 'permission-newer' },
			],
		});
		expect(
			conversationUi.pendingPermissionRequests.map((request) => request.permissionOccurrenceId),
		).toEqual(['permission-initial', 'permission-newer']);

		const replacedViewPermission = transientPermission(
			'permission-replaced-view',
			'run-replaced',
			28,
			'generation-replaced',
		);
		mockGetChatSnapshot.mockResolvedValue(
			chatSnapshot(transientFeed([replacedViewPermission], 1, 'generation-replaced'), [
				{ ordinal: 28, message: replacedViewPermission.message },
			]),
		);
		await controller.loadChat('chat-1');

		expect(conversationUi.getTransientFeed('chat-1')).toMatchObject({
			transcriptViewId: 'generation-1',
			transientRevision: 2,
			rows: [
				{ permissionOccurrenceId: 'permission-initial' },
				{ permissionOccurrenceId: 'permission-newer' },
			],
		});
		expect(mockGetChatSnapshot).toHaveBeenNthCalledWith(1, 'chat-1', 1);
		expect(mockGetChatSnapshot).toHaveBeenNthCalledWith(2, 'chat-1', 1);
		expect(mockGetChatSnapshot).toHaveBeenCalledTimes(2);
	});

	it('keeps catch-up permissions when an old activation returns before replacement history', async () => {
		const clock = vi.spyOn(performance, 'now').mockReturnValue(20);
		const { chatId, cache, registry, selected, output } = mountedTranscriptFixture();
		const ui = new ConversationUiState();
		ui.activateTransientFeed(chatId);
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController({
			...deps,
			chatState: selected,
			conversationUi: ui,
		});
		const addMessageConsumer = vi.fn<(consumer: WsMessageConsumer) => () => void>(() => vi.fn());
		const host = render(ReconnectCoordinatorTestHost, {
			options: {
				ws: { isConnected: false, sendRequest: vi.fn(), addMessageConsumer },
				panels: registry,
				conversationUi: ui,
				sessions: {
					selectedChatId: chatId,
					refreshAfterReconnect: vi.fn(async () => undefined),
					confirmController: vi.fn(),
				},
				getBackgroundCursors: () => [],
				markBackgroundStale() {},
			},
		});
		const old = chatSnapshot(transientFeed([transientPermission('permission-old', 'run', 1)], 1), [
			output(1),
		]);
		const current = chatSnapshot(
			transientFeed(
				[transientPermission('permission-current', 'run', 1, 'generation-current')],
				1,
				'generation-current',
			),
			[output(1)],
		);
		const page = (transcriptViewId: string): CompleteChatHistoryResponse => ({
			chatId,
			transcriptViewId,
			historyState: { kind: 'complete' },
			messages: [output(1)],
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		const activation = Promise.withResolvers<ChatSnapshotResponse>();
		const history = Promise.withResolvers<CompleteChatHistoryResponse>();
		mockGetChatSnapshot.mockReturnValueOnce(activation.promise).mockResolvedValue(current);
		vi.mocked(getChatMessages)
			.mockReset()
			.mockResolvedValueOnce(page('generation-1'))
			.mockReturnValueOnce(history.promise);
		let load: Promise<void> | undefined;
		try {
			await vi.waitFor(() => expect(addMessageConsumer).toHaveBeenCalledOnce());
			const consume = addMessageConsumer.mock.calls[0]![0];
			ui.setExecutionControlFromRefresh(chatId, { ...emptyControl(), serverInstanceId: 'retired' });
			expect(
				consume(
					{ type: 'chat-execution-control-updated', chatId, control: emptyControl() },
					{ connectionStartedAt: 10 },
				),
			).toBe(true);
			ui.setExecutionControlFromRefresh(chatId, emptyControl());
			ui.setTransientFeedFromSnapshot(old.transientFeed);
			load = controller.loadChat(chatId, { restoreBottom: false });
			await vi.waitFor(() =>
				expect(registry.panel('chat-view:window-left')!.transcript.isLoadingMessages).toBe(false),
			);
			expect(mockGetChatSnapshot).toHaveBeenCalledOnce();
			clock.mockReturnValue(30);
			consume(
				{
					type: 'ws-pong',
					clientRequestId: 'probe',
					sentAt: 30,
					serverTime: '2026-01-01T00:00:00.000Z',
					serverInstanceId: 'server-instance-test',
					processing: { outcome: 'snapshot', chats: [] },
				},
				{ requestStartedAt: 30 },
			);
			await vi.waitFor(() => expect(getChatMessages).toHaveBeenCalledTimes(2));
			expect(ui.getTransientFeed(chatId)).toEqual(current.transientFeed);
			expect(cache.readAppliedCursor(chatId)?.transcriptViewId).toBe('generation-1');
			activation.resolve(old);
			await load;
			expect(ui.pendingPermissionRequests.map((request) => request.permissionOccurrenceId)).toEqual(
				['permission-current'],
			);
			history.resolve(page('generation-current'));
			await vi.waitFor(() =>
				expect(cache.readAppliedCursor(chatId)?.transcriptViewId).toBe('generation-current'),
			);
			expect(ui.getTransientFeed(chatId)).toEqual(current.transientFeed);
		} finally {
			activation.resolve(old);
			history.resolve(page('generation-current'));
			await load;
			host.unmount();
			registry.destroy();
			cache.flush();
			clock.mockRestore();
			vi.mocked(getChatMessages).mockReset();
		}
	});

	it('rejects activation permissions after replacement cleared an absent feed', async () => {
		const { chatId, cache, registry, selected, output } = mountedTranscriptFixture();
		const ui = new ConversationUiState();
		ui.activateTransientFeed(chatId);
		ui.setExecutionControlFromRefresh(chatId, emptyControl());
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController({
			...deps,
			chatState: selected,
			conversationUi: ui,
		});
		const activation = Promise.withResolvers<ChatSnapshotResponse>();
		const history = Promise.withResolvers<CompleteChatHistoryResponse>();
		const old = chatSnapshot(transientFeed([transientPermission('permission-old', 'run', 1)], 1), [
			output(1),
		]);
		const page = (transcriptViewId: string): CompleteChatHistoryResponse => ({
			chatId,
			transcriptViewId,
			historyState: { kind: 'complete' },
			messages: [output(1)],
			lastOrdinal: 1,
			pageOldestOrdinal: 1,
			pageNewestOrdinal: 1,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		mockGetChatSnapshot.mockReturnValue(activation.promise);
		vi.mocked(getChatMessages)
			.mockReset()
			.mockResolvedValueOnce(page('generation-1'))
			.mockReturnValueOnce(history.promise);
		const load = controller.loadChat(chatId, { restoreBottom: false });
		let replacement: Promise<boolean> | undefined;
		try {
			await vi.waitFor(() =>
				expect(registry.panel('chat-view:window-left')!.transcript.isLoadingMessages).toBe(false),
			);
			expect(cache.readAppliedCursor(chatId)).toMatchObject({
				transcriptViewId: 'generation-1',
				stale: false,
			});
			expect(ui.getTransientFeed(chatId)).toBeNull();
			ui.removeTransientFeed(chatId);
			registry.handleViewReplacement(chatId);
			replacement = registry.loadChatSnapshot(chatId);
			await vi.waitFor(() => expect(getChatMessages).toHaveBeenCalledTimes(2));
			expect(cache.readAppliedCursor(chatId)).toMatchObject({
				transcriptViewId: 'generation-1',
				stale: true,
			});
			activation.resolve(old);
			await load;
			expect(ui.pendingPermissionRequests).toEqual([]);
			expect(ui.getTransientFeed(chatId)).toBeNull();
			history.resolve(page('generation-current'));
			expect(await replacement).toBe(true);
			expect(cache.readAppliedCursor(chatId)).toMatchObject({
				transcriptViewId: 'generation-current',
				stale: false,
			});
			expect(ui.pendingPermissionRequests).toEqual([]);
		} finally {
			activation.resolve(old);
			history.resolve(page('generation-current'));
			await load;
			await replacement;
			registry.destroy();
			cache.flush();
			vi.mocked(getChatMessages).mockReset();
		}
	});

	it('does not restore the bottom after the user navigates during transcript revalidation', async () => {
		const snapshot = Promise.withResolvers<ChatMessage[]>();
		const { deps } = createDeps();
		deps.chatState.loadMessages = vi.fn(() => snapshot.promise);
		const frames = captureAnimationFrames();
		try {
			const controller = new ConversationSessionController(deps);
			const load = controller.loadChat('chat-1');
			deps.chatState.isUserScrolledUp = true;

			snapshot.resolve([]);
			await load;
			for (const callback of frames.callbacks) callback(0);

			expect(deps.scrollToBottom).not.toHaveBeenCalled();
		} finally {
			frames.restore();
		}
	});

	it('restores the bottom after transcript loading when the viewport remains pinned', async () => {
		const { deps } = createDeps();
		deps.chatState.loadMessages = vi.fn().mockResolvedValue([]);
		const frames = captureAnimationFrames();
		try {
			const controller = new ConversationSessionController(deps);

			await controller.loadChat('chat-1');
			for (const callback of frames.callbacks) callback(0);

			expect(deps.scrollToBottom).toHaveBeenCalledOnce();
		} finally {
			frames.restore();
		}
	});

	it('validates restored transcripts with a matching message limit on chat switch', () => {
		const { deps } = createDeps();
		deps.chatState.activateChat = vi.fn(() => {
			deps.chatState.chatMessages = Array.from(
				{ length: 75 },
				(_, index) => new AssistantMessage('2026-05-14T00:00:00.000Z', `cached ${index}`),
			);
			return { count: 75, stale: false };
		});
		deps.chatState.loadMessages = vi.fn(() => new Promise<never>(() => {}));
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.chatState.loadMessages).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 75,
			purpose: 'activation',
		});
	});

	it('preserves a mounted panel viewport while updating selected-chat runtime state', () => {
		const { deps } = createDeps();
		deps.chatState.hasMountedPresentation.mockReturnValue(true);
		deps.chatState.chatMessages = [
			new AssistantMessage('2026-05-14T00:00:00.000Z', 'mounted transcript'),
		];
		deps.chatState.loadMessages = vi.fn(() => new Promise<never>(() => {}));
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.chatState.activateChat).toHaveBeenCalledWith('chat-1');
		expect(deps.setInitialBottomRestorePending).not.toHaveBeenCalled();
		expect(deps.setIsViewportPinnedToBottom).not.toHaveBeenCalled();
		expect(deps.scrollToBottom).not.toHaveBeenCalled();
		expect(deps.chatState.loadMessages).toHaveBeenCalledWith('chat-1', {
			minimumLimit: 0,
			purpose: 'activation',
		});
		expect(deps.composerState.restoreDraft).toHaveBeenCalledWith('chat-1');
	});

	it('marks initial bottom restoration before restoring a running chat transcript', () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.setInitialBottomRestorePending).toHaveBeenCalledWith('chat-1');
		expect(deps.setInitialBottomRestorePending.mock.invocationCallOrder[0]).toBeLessThan(
			deps.chatState.activateChat.mock.invocationCallOrder[0],
		);
	});

	it('does not mark initial bottom restoration for a draft chat', () => {
		const chat = createRunningChat({ status: 'draft' });
		const { deps } = createDeps(chat);
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.setInitialBottomRestorePending).toHaveBeenCalledWith(null);
		expect(deps.chatState.loadMessages).not.toHaveBeenCalled();
	});

	it('clears transient state without discarding the selected chat draft when project data is absent', () => {
		const chat = createRunningChat({ projectPath: undefined });
		const { deps } = createDeps(chat);
		deps.composerState.inputText = 'stale draft';
		deps.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		const controller = new ConversationSessionController(deps);

		controller.handleChatSwitch('chat-1');

		expect(deps.chatState.activateChat).toHaveBeenCalledWith(null);
		expect(deps.composerState.inputText).toBe('stale draft');
		expect(deps.composerState.images).toHaveLength(1);
		expect(deps.composerState.clearImages).not.toHaveBeenCalled();
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
		expect(deps.conversationUi.activateTransientFeed).toHaveBeenCalledWith(null);
		expect(deps.setIsViewportPinnedToBottom).toHaveBeenCalledWith(true);
		expect(deps.setInitialBottomRestorePending).toHaveBeenCalledWith(null);
		expect(mockGetChatExecutionControl).not.toHaveBeenCalled();
		expect(deps.readReceiptOutbox.enqueue).not.toHaveBeenCalled();
	});

	it('keeps local optimistic messages when a REST history load returns an older snapshot', async () => {
		const optimistic: OptimisticUserInput = {
			chatId: 'chat-1',
			clientMessageId: 'msg-1',
			content: 'optimistic',
			createdAt: '2026-05-14T00:00:01.000Z',
			delivery: 'delivered',
		};
		const loaded = [new AssistantMessage('2026-05-14T00:00:00.000Z', 'older server snapshot')];
		const { deps } = createDeps();
		deps.chatState.optimisticUserInputs = [optimistic];
		deps.chatState.activateChat = vi.fn(() => null);
		deps.chatState.loadMessages = vi.fn().mockResolvedValue(loaded);
		const controller = new ConversationSessionController(deps);

		await controller.loadChat('chat-1');

		expect(deps.chatState.optimisticUserInputs).toEqual([optimistic]);
	});

	describe('handleModelSelectionChange', () => {
		it.each(['accepted', 'rejected'] as const)(
			'settles pending settings before a send: %s',
			async (outcome) => {
				const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
				const controller = new ConversationSessionController(deps);
				deps.composerState.inputText = 'Synthetic prompt';
				const pending = Promise.withResolvers<Awaited<ReturnType<typeof updateChatModel>>>();
				mockUpdateChatModel.mockReturnValueOnce(pending.promise);
				mockRunChat.mockResolvedValueOnce({
					success: true,
					commandType: 'agent-run',
					clientRequestId: 'request-1',
					chatId: 'chat-1',
					turnId: 'turn-1',
					status: 'accepted',
					acceptedAt: '2026-05-14T00:00:00.000Z',
				});
				controller.handleModelSelectionChange({ agentId: 'claude', modelValue: 'opus' });
				const submission = controller.submitForChat('chat-1');
				await flushPromises();
				expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
				expect(mockRunChat).not.toHaveBeenCalled();
				if (outcome === 'accepted')
					pending.resolve({ success: true, chatId: 'chat-1', model: 'opus' });
				else pending.reject(new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'));
				expect(await submission).toBe(outcome);
				expect(mockRunChat).toHaveBeenCalledTimes(outcome === 'accepted' ? 1 : 0);
				if (outcome === 'rejected')
					expect(deps.composerState.restoreDraftIfRevision).toHaveBeenCalled();
			},
		);
		it('applies a same-agent selection through the model update path', () => {
			const { deps } = createDeps(createRunningChat({ agentId: 'claude', model: 'sonnet' }));
			deps.agentState.agentId = 'claude';
			const controller = new ConversationSessionController(deps);

			controller.handleModelSelectionChange({
				agentId: 'claude',
				modelValue: 'opus',
			});

			expect(mockUpdateChatModel).toHaveBeenCalledWith(
				expect.objectContaining({ chatId: 'chat-1', model: 'opus' }),
			);
			expect(deps.chatState.appendLocalNoticeForChat).not.toHaveBeenCalled();
		});

		it('commits a new owner before any prompt and preserves composer content', async () => {
			const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			const attachment = new File(['Synthetic attachment'], 'context.txt');
			deps.composerState.inputText = 'Keep this editable draft';
			deps.composerState.images = [attachment];
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof handoffChat>>>();
			mockHandoffChat.mockReturnValueOnce(pending.promise);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
			expect(mockHandoffChat).toHaveBeenCalledOnce();
			expect(controller.isDirectAdmissionPending('chat-1')).toBe(true);
			expect(deps.agentState.agentId).toBe('claude');
			await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
			const chat = {
				...createServerEntry('chat-1'),
				agentId: 'codex',
				model: 'gpt-5.5',
				agentOwnershipEpoch: 'epoch-target',
				agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
			};
			pending.resolve({ success: true, chatId: chat.id, chat });
			await flushPromises();
			expect(deps.sessions.reconcileAcceptedHandoffProjection).toHaveBeenCalledWith(chat);
			expect(deps.agentState.agentId).toBe('codex');
			expect(deps.composerState.inputText).toBe('Keep this editable draft');
			expect(deps.composerState.images).toEqual([attachment]);
			expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
			expect(mockRunChat).not.toHaveBeenCalled();
		});

		it('keeps a late handoff response out of another active composer', async () => {
			const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof handoffChat>>>();
			mockHandoffChat.mockReturnValueOnce(pending.promise);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
			const other = createRunningChat({ id: 'chat-2', agentId: 'claude', model: 'opus' });
			deps.sessions.byId[other.id] = other;
			deps.sessions.selectedChat = other;
			deps.sessions.selectedChatId = other.id;
			controller.handleChatSwitchIfChanged(other.id);
			deps.composerState.inputText = 'Other draft';
			pending.resolve({
				success: true,
				chatId: 'chat-1',
				chat: {
					...createServerEntry('chat-1'),
					agentId: 'codex',
					model: 'gpt-5.5',
					agentOwnershipEpoch: 'epoch-target',
					agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
				},
			});
			await flushPromises();
			expect(deps.sessions.byId['chat-1'].agentId).toBe('codex');
			expect(deps.agentState.agentId).toBe('claude');
			expect(deps.composerState.inputText).toBe('Other draft');
		});

		it('does not apply a late handoff response over a newer ownership projection', async () => {
			const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
			const controller = new ConversationSessionController(deps);
			const pending = Promise.withResolvers<Awaited<ReturnType<typeof handoffChat>>>();
			mockHandoffChat.mockReturnValueOnce(pending.promise);
			controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
			const newer = createRunningChat({
				agentId: 'claude',
				model: 'opus',
				agentOwnershipEpoch: 'epoch-newer',
			});
			deps.sessions.byId[newer.id] = newer;
			deps.sessions.selectedChat = newer;
			pending.resolve({
				success: true,
				chatId: newer.id,
				chat: {
					...createServerEntry(newer.id),
					agentId: 'codex',
					agentOwnershipEpoch: 'epoch-target',
				},
			});
			await vi.waitFor(() => expect(controller.isDirectAdmissionPending(newer.id)).toBe(false));
			expect(deps.sessions.reconcileAcceptedHandoffProjection).not.toHaveBeenCalled();
			expect(deps.sessions.quietRefreshChats).toHaveBeenCalledOnce();
			expect(deps.agentState.agentId).toBe('claude');
			expect(deps.agentState.setModelSelection).toHaveBeenLastCalledWith(
				expect.objectContaining({ model: 'opus' }),
			);
		});

		it.each(['rejected', 'unknown'] as const)(
			'preserves input after a %s handoff without resubmitting',
			async (outcome) => {
				const { deps } = createDeps(createRunningChat({ model: 'sonnet' }));
				deps.composerState.inputText = 'Retained input';
				mockHandoffChat.mockRejectedValueOnce(
					outcome === 'rejected'
						? new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED')
						: new TypeError('Synthetic connection loss'),
				);
				const controller = new ConversationSessionController(deps);
				controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
				await vi.waitFor(() => expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalled());
				expect(mockHandoffChat).toHaveBeenCalledOnce();
				expect(deps.composerState.inputText).toBe('Retained input');
				expect(deps.agentState.agentId).toBe('claude');
				expect(deps.chatState.appendLocalNoticeForChat).toHaveBeenCalledWith(
					'chat-1',
					'error',
					expect.any(String),
				);
				expect(deps.sessions.quietRefreshChats).toHaveBeenCalledTimes(
					outcome === 'unknown' ? 1 : 0,
				);
				expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
				expect(mockRunChat).not.toHaveBeenCalled();
			},
		);
	});
});
