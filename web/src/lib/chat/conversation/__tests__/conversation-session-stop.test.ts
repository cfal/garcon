import {
	mockInterruptAndSendChat,
	mockStopChat,
	flushPromises,
	createRunningChat,
	emptyControl,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { interruptAndSendChat, stopChat } from '$lib/api/chats.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import { type ExecutionResponseReceiver } from '../conversation-ui-state.svelte.js';

describe('ConversationSessionController', () => {
	it('applies the paused queue snapshot returned by Stop', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const control: ChatExecutionControlState = {
			serverInstanceId: 'server-instance-test',
			queue: {
				entries: [
					{
						id: 'entry-1',
						content: 'queued',
						kind: 'turn',
						attachments: [],
						revision: 1,
						createdAt: '2026-07-17T00:00:00.000Z',
						updatedAt: '2026-07-17T00:00:00.000Z',
					},
				],
				steeringEntryId: null,
				recentlyDispatched: [],
				reorderRevision: 0,
				pause: {
					id: 'pause-1',
					kind: 'manual' as const,
					pausedAt: '2026-07-17T00:00:00.000Z',
				},
			},
			version: 2,
			updatedAt: '2026-07-17T00:00:00.000Z',
		};
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'interrupt-requested',
			control,
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.chatState.clearLocalNoticesForChat).not.toHaveBeenCalled();
		expect(deps.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
			'chat-1',
			control,
		);
		expect(deps.lifecycle.beginStopping).toHaveBeenCalledWith('chat-1', expect.any(String));
		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
	});

	it('uses the distinct interrupt command without invoking Stop', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockInterruptAndSendChat.mockResolvedValue({
			success: true,
			commandType: 'agent-interrupt-and-send',
			clientRequestId: 'req-interrupt',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'interrupt-requested',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleInterruptAndSendForChat('chat-1');

		expect(deps.chatState.clearLocalNoticesForChat).toHaveBeenCalledExactlyOnceWith('chat-1');
		expect(mockInterruptAndSendChat).toHaveBeenCalledWith(
			expect.objectContaining({
				chatId: 'chat-1',
				agentId: 'claude',
			}),
		);
		expect(mockStopChat).not.toHaveBeenCalled();
		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		expect(deps.lifecycle.clearTurnStatus).not.toHaveBeenCalled();
	});

	it.each(['stop', 'interrupt'] as const)(
		'captures the %s response fence before dispatch',
		async (command) => {
			const { deps } = createDeps(createRunningChat({ isProcessing: true }));
			const receiver = {
				setExecutionControlFromLiveUpdate: vi.fn(),
				setExecutionControlFromRefresh: vi.fn(),
				setTransientFeedFromSnapshot: vi.fn(() => ({ kind: 'stale' as const })),
			} satisfies ExecutionResponseReceiver;
			const capture = vi
				.spyOn(deps.conversationUi, 'captureExecutionResponse')
				.mockReturnValue(receiver);
			const stopReply = Promise.withResolvers<Awaited<ReturnType<typeof stopChat>>>();
			const interruptReply =
				Promise.withResolvers<Awaited<ReturnType<typeof interruptAndSendChat>>>();
			mockStopChat.mockImplementationOnce(() => {
				expect(capture).toHaveBeenCalledOnce();
				return stopReply.promise;
			});
			mockInterruptAndSendChat.mockImplementationOnce(() => {
				expect(capture).toHaveBeenCalledOnce();
				return interruptReply.promise;
			});
			const controller = new ConversationSessionController(deps);
			const stopping =
				command === 'stop'
					? controller.handleAbortForChat('chat-1')
					: controller.handleInterruptAndSendForChat('chat-1');
			expect(capture).toHaveBeenCalledOnce();
			expect(receiver.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
			const response = {
				success: true as const,
				clientRequestId: 'request',
				status: 'accepted' as const,
				acceptedAt: '2026-07-17T00:00:00.000Z',
				outcome: 'already-idle' as const,
				control: emptyControl(),
			};
			deps.requestProcessingSnapshot.mockImplementationOnce(async () => {
				expect(receiver.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith(
					'chat-1',
					response.control,
				);
			});
			if (command === 'stop') stopReply.resolve({ ...response, commandType: 'agent-stop' });
			else interruptReply.resolve({ ...response, commandType: 'agent-interrupt-and-send' });
			await stopping;
			expect(capture).toHaveBeenCalledOnce();
			expect(receiver.setExecutionControlFromLiveUpdate).toHaveBeenCalledExactlyOnceWith(
				'chat-1',
				response.control,
			);
			expect(deps.conversationUi.setExecutionControlFromLiveUpdate).not.toHaveBeenCalled();
			expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		},
	);

	it('treats an already-idle Stop as satisfied and requests reconciliation', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-false',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.requestProcessingSnapshot).toHaveBeenCalledWith('stop-probe');
		expect(deps.lifecycle.restoreStopping).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toEqual([]);
	});

	it('keeps a satisfied Stop successful when its immediate reconciliation fails', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-idle',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		deps.requestProcessingSnapshot.mockRejectedValue(new Error('probe unavailable'));
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.lifecycle.restoreStopping).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toEqual([]);
	});

	it('does not issue a second Stop while the first request owns noninterruptible Stopping', async () => {
		const result = Promise.withResolvers<Awaited<ReturnType<typeof stopChat>>>();
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const lifecycle = new ConversationLifecycleState();
		lifecycle.beginTurn('chat-1');
		Object.defineProperty(deps, 'lifecycle', { value: lifecycle });
		deps.lifecycleForChat.mockReturnValue(lifecycle);
		mockStopChat.mockReturnValue(result.promise);
		const controller = new ConversationSessionController(deps);

		const first = controller.handleAbort();
		await controller.handleAbort();

		expect(mockStopChat).toHaveBeenCalledOnce();
		result.resolve({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		await first;
	});

	it('treats an already-idle Interrupt and Send as satisfied', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockInterruptAndSendChat.mockResolvedValue({
			success: true,
			commandType: 'agent-interrupt-and-send',
			clientRequestId: 'req-interrupt-false',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'already-idle',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleInterruptAndSendForChat('chat-1');

		expect(deps.lifecycle.restoreStopping).not.toHaveBeenCalled();
		expect(deps.chatState.localNotices).toEqual([]);
	});

	it('restores the request-scoped status when abort transport fails', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockRejectedValueOnce(new Error('network failed'));
		const controller = new ConversationSessionController(deps);

		controller.handleAbort();
		await flushPromises();

		expect(deps.lifecycle.beginStopping).toHaveBeenCalledWith('chat-1', expect.any(String));
		expect(deps.lifecycle.restoreStopping).toHaveBeenCalledWith(
			'chat-1',
			expect.any(String),
			expect.any(Object),
		);
		expect(deps.chatState.localNotices).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to stop chat: network failed',
			}),
		]);
	});

	it('restores status and reports an explicit provider stop failure', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		mockStopChat.mockResolvedValue({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-failed',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'failed',
			control: emptyControl(),
		});
		const controller = new ConversationSessionController(deps);

		await controller.handleAbort();

		expect(deps.lifecycle.restoreStopping).toHaveBeenCalledOnce();
		expect(deps.chatState.localNotices).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to stop chat: Stop request failed. The chat is still running.',
			}),
		]);
	});

	it('does not let a failed Stop restore over a newer processing phase', async () => {
		const result = Promise.withResolvers<Awaited<ReturnType<typeof stopChat>>>();
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const lifecycle = new ConversationLifecycleState();
		lifecycle.beginTurn('chat-1');
		Object.defineProperty(deps, 'lifecycle', { value: lifecycle });
		deps.lifecycleForChat.mockReturnValue(lifecycle);
		mockStopChat.mockReturnValue(result.promise);
		const controller = new ConversationSessionController(deps);

		const stop = controller.handleAbort();
		lifecycle.applyProcessingPhase('chat-1', 'running');
		result.resolve({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-failed',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'failed',
			control: emptyControl(),
		});
		await stop;

		expect(lifecycle.phase).toBe('running');
		expect(lifecycle.loadingStatus).toMatchObject({
			text: 'Processing',
			canInterrupt: true,
		});
	});

	it('does not let a delayed failed Stop mutate the newly selected chat', async () => {
		const result = Promise.withResolvers<Awaited<ReturnType<typeof stopChat>>>();
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const targetLifecycle = new ConversationLifecycleState();
		const selectedLifecycle = new ConversationLifecycleState();
		targetLifecycle.beginTurn('chat-1');
		selectedLifecycle.beginTurn('chat-2');
		deps.lifecycleForChat.mockImplementation((chatId: string) =>
			chatId === 'chat-1' ? targetLifecycle : selectedLifecycle,
		);
		mockStopChat.mockReturnValue(result.promise);
		const controller = new ConversationSessionController(deps);

		const stop = controller.handleAbort();
		deps.sessions.selectedChatId = 'chat-2';
		deps.chatState.activeChatId = 'chat-2';
		result.resolve({
			success: true,
			commandType: 'agent-stop',
			clientRequestId: 'req-stop-failed',
			status: 'accepted',
			acceptedAt: '2026-07-17T00:00:00.000Z',
			outcome: 'failed',
			control: emptyControl(),
		});
		await stop;

		expect(selectedLifecycle.currentChatId).toBe('chat-2');
		expect(selectedLifecycle.phase).toBe('running');
		expect(selectedLifecycle.loadingStatus).toMatchObject({
			text: 'Processing',
			canInterrupt: true,
		});
		expect(deps.chatState.localNotices).toEqual([]);
		expect(deps.chatState.localNoticesByChatId['chat-1']).toEqual([
			expect.objectContaining({
				noticeType: 'error',
				content: 'Failed to stop chat: Stop request failed. The chat is still running.',
			}),
		]);
	});
});
