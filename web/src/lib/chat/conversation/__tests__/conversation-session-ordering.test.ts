import { describe, expect, it, vi } from 'vitest';
import {
	controlWithQueue,
	createDeps,
	createRunningChat,
	emptyControl,
	flushPromises,
	mockCreateQueuedInput,
	mockRunChat,
} from './conversation-session-fixture.js';
import { createQueuedInput, runChat } from '$lib/api/chats.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { trackScriptPolicyWrite } from '../script-policy-write-barrier.js';

function runResponse() {
	return {
		success: true as const,
		commandType: 'agent-run' as const,
		clientRequestId: 'request-run',
		chatId: 'chat-1',
		turnId: 'turn-1',
		status: 'accepted' as const,
		acceptedAt: '2026-08-04T00:00:00.000Z',
	};
}

function queueResponse() {
	return {
		success: true as const,
		commandType: 'queue-entry-create' as const,
		clientRequestId: 'request-queue',
		chatId: 'chat-1',
		status: 'accepted' as const,
		acceptedAt: '2026-08-04T00:00:00.000Z',
		entryId: 'entry-new',
		control: emptyControl(),
	};
}

describe('ConversationSessionController submission ordering', () => {
	it('claims admission before clearing the composer and preserves a refused later draft', async () => {
		const firstRequest = Promise.withResolvers<Awaited<ReturnType<typeof runChat>>>();
		mockRunChat.mockReturnValueOnce(firstRequest.promise);
		const { deps } = createDeps();
		const events: string[] = [];
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			events.push(controller.isDirectAdmissionPending('chat-1') ? 'clear:admitted' : 'clear:unclaimed');
			deps.composerState.inputText = '';
			deps.composerState.images = [];
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'first message';

		const first = controller.submitForChat('chat-1');
		await flushPromises();
		deps.composerState.inputText = 'second message';
		const second = await controller.submitForChat('chat-1');

		firstRequest.resolve(runResponse());
		const firstOutcome = await first;
		expect({
			outcome: firstOutcome,
			calls: mockRunChat.mock.calls.length,
			notices: deps.chatState.localNotices,
		}).toEqual({ outcome: 'accepted', calls: 1, notices: [] });
		expect(second).toBe('no-op');
		expect(events).toEqual(['clear:admitted']);
		expect(deps.composerState.inputText).toBe('second message');
	});

	it('releases direct admission before a queued request so a second message can follow', async () => {
		const firstRequest = Promise.withResolvers<Awaited<ReturnType<typeof createQueuedInput>>>();
		const { deps } = createDeps(createRunningChat({ isProcessing: false }));
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue({
				pause: { id: 'pause-1', kind: 'manual', pausedAt: '2026-08-04T00:00:00.000Z' },
			}),
		);
		const events: string[] = [];
		const controller = new ConversationSessionController(deps);
		mockCreateQueuedInput
			.mockImplementationOnce(() => {
				events.push(
					controller.isDirectAdmissionPending('chat-1') ? 'first:admitted' : 'first:released',
				);
				return firstRequest.promise;
			})
			.mockImplementationOnce(async () => {
				events.push(
					controller.isDirectAdmissionPending('chat-1') ? 'second:admitted' : 'second:released',
				);
				return queueResponse();
			});
		deps.composerState.inputText = 'first queued message';
		deps.composerState.images = [new File(['attachment'], 'image.png', { type: 'image/png' })];

		const first = controller.submitForChat('chat-1');
		await flushPromises();
		expect(controller.isDirectAdmissionPending('chat-1')).toBe(false);
		await vi.waitFor(() => expect(mockCreateQueuedInput).toHaveBeenCalledOnce());
		deps.composerState.inputText = 'second queued message';
		const second = await controller.submitForChat('chat-1');
		firstRequest.resolve(queueResponse());
		await expect(first).resolves.toBe('accepted');

		expect(second).toBe('accepted');
		expect(events).toEqual(['first:released', 'second:released']);
		expect(mockCreateQueuedInput).toHaveBeenCalledTimes(2);
	});

	it('rechecks a changed agent pick immediately after the policy wait', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController(deps);
		controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
		await flushPromises();
		if (!controller.pendingAgentHandoff('chat-1')) throw new Error('Missing pending agent pick');
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const events: string[] = [];
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			events.push('clear');
			return deps.composerState.contentRevision;
		});
		mockCreateQueuedInput.mockImplementation(async () => {
			events.push('queue');
			return queueResponse();
		});
		deps.composerState.inputText = 'Continue with the original owner';

		const submission = controller.submitForChat('chat-1');
		controller.discardPendingAgentHandoff('chat-1');
		policyWrite.resolve();

		await expect(submission).resolves.toBe('no-op');
		expect(events).toEqual([]);
		expect(deps.composerState.inputText).toBe('Continue with the original owner');
		expect(mockRunChat).not.toHaveBeenCalled();
	});

	it('locks the pending agent before settings settle and unlocks on failure', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController(deps);
		controller.handleModelSelectionChange({ agentId: 'codex', modelValue: 'gpt-5.5' });
		await flushPromises();
		expect(controller.pendingAgentHandoff('chat-1')).not.toBeNull();
		const settings = Promise.withResolvers<boolean>();
		const pending = vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValue(settings.promise);
		deps.composerState.inputText = 'Send to the new agent';
		const submission = controller.submitForChat('chat-1');
		await flushPromises();
		expect(pending).toHaveBeenCalledWith('chat-1');
		expect(controller.executionSettingsLocked('chat-1')).toBe(true);
		settings.resolve(false);
		await expect(submission).resolves.toBe('rejected');
		expect(controller.executionSettingsLocked('chat-1')).toBe(false);
	});

	it('holds the settings admission lock before waiting and refuses a concurrent clear', async () => {
		const settings = Promise.withResolvers<boolean>();
		const { deps } = createDeps();
		vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValue(settings.promise);
		mockRunChat.mockResolvedValue(runResponse());
		const events: string[] = [];
		deps.composerState.clearAfterSubmit.mockImplementation(() => {
			events.push(controller.isDirectAdmissionPending('chat-1') ? 'clear:locked' : 'clear:unlocked');
			deps.composerState.inputText = '';
			deps.composerState.contentRevision += 1;
			return deps.composerState.contentRevision;
		});
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'first message';

		const first = controller.submitForChat('chat-1');
		deps.composerState.inputText = 'second message';
		const second = controller.submitForChat('chat-1');
		settings.resolve(true);
		const [firstOutcome, secondOutcome] = await Promise.all([first, second]);

		expect(secondOutcome).toBe('no-op');
		expect(firstOutcome).toBe('accepted');
		expect(events).toEqual(['clear:locked']);
		expect(deps.composerState.inputText).toBe('second message');
		expect(mockRunChat).toHaveBeenCalledOnce();
	});

	it('uses the queue tail pinned at entry after the visible control changes', async () => {
		const settings = Promise.withResolvers<boolean>();
		const { deps } = createDeps(createRunningChat({ isProcessing: false }));
		vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValue(settings.promise);
		deps.conversationUi.getExecutionControl.mockReturnValue(
			controlWithQueue({
				entries: [
					{
						id: 'entry-pinned',
						content: 'Pinned predecessor',
						kind: 'turn',
						attachments: [],
						owner: {
							agentId: 'claude',
							executorId: 'local',
							projectPath: '/workspace/project',
							model: 'sonnet',
						},
						revision: 1,
						createdAt: '2026-08-04T00:00:00.000Z',
						updatedAt: '2026-08-04T00:00:00.000Z',
					},
				],
			}),
		);
		const events: string[] = [];
		mockCreateQueuedInput.mockImplementation(async () => {
			events.push('queue');
			return queueResponse();
		});
		mockRunChat.mockImplementation(async () => {
			events.push('run');
			return runResponse();
		});
		deps.composerState.inputText = 'Follow the pinned predecessor';

		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		deps.conversationUi.getExecutionControl.mockReturnValue(emptyControl());
		settings.resolve(true);

		await expect(submission).resolves.toBe('accepted');
		expect(events).toEqual(['queue']);
		expect(mockCreateQueuedInput).toHaveBeenCalledWith(
			expect.objectContaining({
				expectedQueueDestination: expect.objectContaining({ tailEntryId: 'entry-pinned' }),
			}),
		);
	});

	it('restores an untouched draft before reporting attachment preparation failure', async () => {
		const { deps } = createDeps();
		const events: string[] = [];
		deps.composerState.restoreDraftIfRevision.mockImplementation(() => {
			events.push('restore');
			return true;
		});
		deps.chatState.appendLocalNoticeForChat.mockImplementation(() => {
			events.push('notice');
		});
		deps.composerState.inputText = 'Keep this attachment draft';
		deps.composerState.images = [new File(['attachment'], 'image.png', { type: 'image/png' })];
		const reading = Promise.withResolvers<FileReader>();
		const spy = vi.spyOn(FileReader.prototype, 'readAsDataURL').mockImplementationOnce(function (this: FileReader) {
			reading.resolve(this);
		});
		try {
			const submission = new ConversationSessionController(deps).submitForChat('chat-1');
			const reader = await reading.promise;
			reader.dispatchEvent(new ProgressEvent('error'));
			await expect(submission).resolves.toBe('rejected');

			expect(events).toEqual(['restore', 'notice']);
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		} finally {
			spy.mockRestore();
		}
	});

	it('keeps the turn state captured at entry across the policy wait', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: false }));
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const events: string[] = [];
		mockRunChat.mockImplementation(async () => {
			events.push('run');
			return runResponse();
		});
		mockCreateQueuedInput.mockImplementation(async () => {
			events.push('queue');
			return queueResponse();
		});
		deps.composerState.inputText = 'Use the entry route';

		const submission = new ConversationSessionController(deps).submitForChat('chat-1');
		deps.sessions.byId['chat-1'] = {
			...deps.sessions.byId['chat-1'],
			isProcessing: true,
			processingPhase: 'running',
		};
		policyWrite.resolve();

		await expect(submission).resolves.toBe('accepted');
		expect(events).toEqual(['run']);
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
	});
});
