import { describe, expect, it, vi } from 'vitest';
import {
	controlWithQueue,
	createDeps,
	createClearDeps,
	createRunningChat,
	emptyControl,
	flushPromises,
	mockCreateQueuedInput,
	mockRunChat,
} from './conversation-session-fixture.js';
import { ApiError } from '$lib/api/client.js';
import { createQueuedInput, runChat } from '$lib/api/chats.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { trackScriptPolicyWrite } from '../script-policy-write-barrier.js';
import { ChatDraftStore } from '../../composer/chat-draft-store.svelte.js';
import { ComposerState } from '../../composer/composer.svelte.js';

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
	const busy = new ApiError(409, 'Another turn started', 'SESSION_BUSY', undefined, true);

	it('queues the same message and attachment once when another tab wins admission', async () => {
		const first = createDeps().deps;
		const second = createDeps().deps;
		first.composerState.inputText = 'first';
		second.composerState.inputText = 'follow up';
		second.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		mockRunChat.mockResolvedValueOnce(runResponse()).mockRejectedValueOnce(busy);
		const queued = queueResponse();
		queued.control.queue.entries.push({
			id: queued.entryId, kind: 'turn', content: 'follow up', attachments: [], revision: 1,
			createdAt: queued.acceptedAt, updatedAt: queued.acceptedAt,
		});
		mockCreateQueuedInput.mockResolvedValueOnce(queued);

		await expect(new ConversationSessionController(first).submitForChat('chat-1')).resolves.toBe('accepted');
		await expect(new ConversationSessionController(second).submitForChat('chat-1')).resolves.toBe('accepted');

		expect(mockRunChat).toHaveBeenCalledTimes(2);
		const direct = mockRunChat.mock.calls[1][0];
		expect(direct.images).toHaveLength(1);
		expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
		expect(mockCreateQueuedInput.mock.calls[0][0]).toMatchObject({
			chatId: direct.chatId, transcriptViewId: direct.transcriptViewId, content: direct.command,
			images: direct.images, expectedAgentOwnershipEpoch: direct.expectedAgentOwnershipEpoch,
			expectedQueueDestination: { agentId: 'claude', tailEntryId: null },
		});
		expect(second.conversationUi.setExecutionControlFromLiveUpdate).toHaveBeenCalledWith('chat-1', queued.control);
		expect(first.chatState.optimisticUserInputs).toHaveLength(1);
		expect(second.chatState.optimisticUserInputs).toEqual([]);
		expect(second.chatState.localNotices).toEqual([]);
		expect(second.composerState.inputText).toBe('');
		expect(second.composerState.clearAfterSubmit).toHaveBeenCalledOnce();
	});

	const chipIds = ['00000000-0000-4000-8000-0000000000b1', '00000000-0000-4000-8000-0000000000a1'];

	function draftWithTwoChips() {
		const { deps } = createDeps();
		const composer = new ComposerState(new ChatDraftStore(), { activeChatId: 'chat-1' });
		composer.inputText = 'follow up';
		composer.preambles = chipIds.map((id, index) => ({ id, name: index === 0 ? 'second' : 'first' }));
		return { composer, session: new ConversationSessionController({ ...deps, composerState: composer }) };
	}

	it('passes the same ordered chips to run and the busy queue fallback', async () => {
		const { session } = draftWithTwoChips();
		mockRunChat.mockRejectedValueOnce(busy);
		mockCreateQueuedInput.mockResolvedValueOnce(queueResponse());

		await expect(session.submitForChat('chat-1')).resolves.toBe('accepted');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
		expect(mockRunChat.mock.calls[0][0].addPreambleIds).toEqual(chipIds);
		expect(mockCreateQueuedInput.mock.calls[0][0].addPreambleIds).toEqual(mockRunChat.mock.calls[0][0].addPreambleIds);
	});

	it('restores both chips when the busy queue fallback refuses', async () => {
		const { composer, session } = draftWithTwoChips();
		mockRunChat.mockRejectedValueOnce(busy);
		mockCreateQueuedInput.mockRejectedValueOnce(new ApiError(409, 'Queue refused', 'SESSION_BUSY'));

		await expect(session.submitForChat('chat-1')).resolves.toBe('rejected');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
		expect(composer.preambles.map(chip => chip.id)).toEqual(chipIds);
		expect(composer.inputText).toBe('follow up');
	});

	it('restores the draft and shows only the queue error if both routes refuse it', async () => {
		const { deps } = createDeps();
		deps.composerState.inputText = 'keep this';
		mockRunChat.mockRejectedValueOnce(busy);
		mockCreateQueuedInput.mockRejectedValueOnce(new ApiError(409, 'Queue refused', 'SESSION_BUSY'));

		await expect(new ConversationSessionController(deps).submitForChat('chat-1')).resolves.toBe('rejected');

		expect(mockRunChat).toHaveBeenCalledOnce();
		expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
		expect(deps.chatState.optimisticUserInputs).toEqual([]);
		expect(deps.composerState.inputText).toBe('keep this');
		expect(deps.chatState.localNotices).toHaveLength(1);
		expect(deps.chatState.localNotices[0].content).toContain('Queue refused');
	});

	it('restores a busy send made while a settings change was pending', async () => {
		const { deps } = createDeps();
		deps.composerState.inputText = 'use the new settings';
		vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValue(Promise.resolve(true));
		mockRunChat.mockRejectedValueOnce(busy);
		await expect(new ConversationSessionController(deps).submitForChat('chat-1')).resolves.toBe('rejected');
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('use the new settings');
	});

	it('keeps a literal model override out of the queue', async () => {
		const { deps } = createClearDeps();
		deps.agentState.model = 'opus';
		deps.composerState.inputText = 'with this model';
		mockRunChat.mockRejectedValueOnce(busy);
		await expect(new ConversationSessionController(deps).submitForChat('chat-1')).resolves.toBe('rejected');
		expect(mockRunChat.mock.calls[0][0].model).toBe('opus');
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('with this model');
	});

	it('shows a permission refusal even when its code is SESSION_BUSY', async () => {
		const { deps } = createDeps();
		deps.composerState.inputText = 'check permissions';
		mockRunChat.mockRejectedValueOnce(new ApiError(409, 'Re-select the permission mode', 'SESSION_BUSY'));

		await expect(new ConversationSessionController(deps).submitForChat('chat-1')).resolves.toBe('rejected');
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('check permissions');
		expect(deps.chatState.localNotices[0].content).toContain('Re-select the permission mode');
	});

	it('holds admission until the queue accepts the first send', async () => {
		const { deps } = createDeps();
		const controller = new ConversationSessionController(deps);
		const queued = Promise.withResolvers<Awaited<ReturnType<typeof createQueuedInput>>>();
		const started = Promise.withResolvers<void>();
		mockRunChat.mockRejectedValueOnce(busy).mockResolvedValueOnce(runResponse());
		mockCreateQueuedInput.mockImplementationOnce(() => {
			started.resolve();
			return queued.promise;
		});
		deps.composerState.inputText = 'first';
		const first = controller.submitForChat('chat-1');
		await started.promise;
		deps.composerState.inputText = 'second';
		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
		expect(mockRunChat).toHaveBeenCalledOnce();
		queued.resolve(queueResponse());
		await expect(first).resolves.toBe('accepted');
		expect(deps.composerState.inputText).toBe('second');
		await expect(controller.submitForChat('chat-1')).resolves.toBe('accepted');
		expect(mockRunChat.mock.calls[1][0].command).toBe('second');
	});

	it('keeps the view used after reading attachments and a later queue error', async () => {
		const { deps } = createDeps();
		deps.chatState.getCursorForChat.mockReturnValueOnce({ transcriptViewId: '', lastOrdinal: 0 });
		deps.composerState.inputText = 'describe this';
		deps.composerState.images = [new File(['hello'], 'hello.txt', { type: 'text/plain' })];
		mockRunChat.mockImplementationOnce(async () => {
			deps.chatState.getCursorForChat.mockReturnValue({ transcriptViewId: 'replacement', lastOrdinal: 0 });
			deps.chatState.appendLocalNoticeForChat('chat-1', 'error', 'Queue paused');
			throw busy;
		});
		mockCreateQueuedInput.mockResolvedValueOnce(queueResponse());
		await expect(new ConversationSessionController(deps).submitForChat('chat-1')).resolves.toBe('accepted');
		expect(mockRunChat.mock.calls[0][0].transcriptViewId).toBe('generation-1');
		expect(mockCreateQueuedInput.mock.calls[0][0].transcriptViewId).toBe('generation-1');
		expect(deps.chatState.localNotices[0].content).toBe('Queue paused');
	});

	it('does not queue another kind of conflict', async () => {
		const { deps } = createDeps();
		deps.composerState.inputText = 'keep this';
		mockRunChat.mockRejectedValueOnce(new ApiError(409, 'Changed', 'EXPECTED_AGENT_MISMATCH', undefined, true));
		await expect(new ConversationSessionController(deps).submitForChat('chat-1')).resolves.toBe('rejected');
		expect(mockCreateQueuedInput).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('keep this');
	});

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
