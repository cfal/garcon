import {
	mockForkChat,
	mockForkRunChat,
	mockSelfHandoffRunChat,
	mockRunChat,
	mockCreateQueuedInput,
	mockSteerChat,
	flushPromises,
	createRunningChat,
	emptyControl,
	createServerEntry,
	createDeps,
} from './conversation-session-fixture.js';
import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { ConversationSessionController } from '../conversation-session-controller.svelte.ts';
import { trackScriptPolicyWrite } from '../script-policy-write-barrier.js';

describe('ConversationSessionController', () => {
	it.each(['preflight', 'slash', 'accepted input', 'settings'] as const)(
		'characterizes submission wait for %s', async stage => {
			for (const change of ['ownership', 'executor', 'agent', 'selection', 'draft', 'revocation']) {
				const { deps } = createDeps();
				const controller = new ConversationSessionController(deps);
				const write = Promise.withResolvers<void>();
				const settings = Promise.withResolvers<boolean>();
				const chat = deps.sessions.byId['chat-1'];
				deps.composerState.inputText = stage === 'slash' ? '/fork continue' : 'original';
				if (stage === 'preflight') trackScriptPolicyWrite(chat.id, write.promise);
				else vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockImplementationOnce(() => {
					if (stage !== 'accepted input') return settings.promise;
					trackScriptPolicyWrite(chat.id, write.promise);
					return null;
				});
				const response = {
					success: true, clientRequestId: 'request', chatId: chat.id, turnId: 'turn',
					status: 'accepted', acceptedAt: '2026-05-14T00:00:00.000Z',
				} as const;
				mockRunChat.mockClear().mockResolvedValue({ ...response, commandType: 'agent-run' });
				mockForkRunChat.mockClear().mockResolvedValue({
					...response, commandType: 'fork-run', chatId: 'child', chat: createServerEntry('child'),
				});
				const submission = controller.submitForChat(chat.id);
				expect(mockRunChat).not.toHaveBeenCalled();
				expect(mockForkRunChat).not.toHaveBeenCalled();
				expect(deps.composerState.inputText === '').toBe(stage === 'settings' || stage === 'accepted input');
				if (stage === 'preflight') expect(controller.isDirectAdmissionPending(chat.id)).toBe(true);
				switch (change) {
					case 'ownership': deps.sessions.byId[chat.id] = { ...chat, agentOwnershipEpoch: 'next' }; break;
					case 'executor': deps.sessions.byId[chat.id] = { ...chat, executorId: 'other' }; break;
					case 'agent': deps.sessions.byId[chat.id] = { ...chat, agentId: 'codex' }; break;
					case 'selection': deps.sessions.selectedChatId = 'other'; break;
					case 'revocation': deps.canSubmitToExecutor.mockReturnValue(false); break;
					case 'draft':
						deps.composerState.inputText = 'edited';
						deps.composerState.contentRevision++;
						break;
				}
				write.resolve();
				settings.resolve(true);
				const expected = stage === 'slash' && ['ownership', 'executor', 'agent'].includes(change)
					? 'rejected'
					: (stage === 'preflight' && change === 'ownership') ||
						((stage === 'slash' || stage === 'preflight') && ['selection', 'draft'].includes(change))
						? 'no-op' : 'accepted';
				expect(await submission, change).toBe(expected);
				expect(stage === 'slash' ? mockForkRunChat : mockRunChat).toHaveBeenCalledTimes(expected === 'accepted' ? 1 : 0);
				if (change === 'draft') expect(deps.composerState.inputText).toBe('edited');
			}
		},
	);

	it.each(['run', 'queue'] as const)(
		'keeps the captured owner in the %s payload when chat ownership changes during settings',
		async (route) => {
			const chat = createRunningChat({
				id: 'chat-a',
				agentId: 'claude',
				agentOwnershipEpoch: 'epoch-a',
				isProcessing: route === 'queue',
			});
			const { deps } = createDeps(chat);
			const controller = new ConversationSessionController(deps);
			const settings = Promise.withResolvers<boolean>();
			vi.spyOn(deps.sessions.settingsMutations, 'pendingFor').mockReturnValueOnce(settings.promise);
			deps.composerState.inputText = 'Original A prompt';
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'request-a',
				chatId: chat.id,
				turnId: 'turn-a',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			mockCreateQueuedInput.mockResolvedValueOnce({
				success: true,
				commandType: 'queue-entry-create',
				clientRequestId: 'request-a',
				chatId: chat.id,
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
				entryId: 'entry-a',
				control: emptyControl(),
			});

			const submission = controller.submitForChat(chat.id);
			const successor = {
				...chat,
				agentId: 'codex',
				agentOwnershipEpoch: 'epoch-successor',
			};
			const selectedSuccessor = {
				...successor,
				id: 'chat-successor',
			};
			deps.sessions.byId[chat.id] = successor;
			deps.sessions.byId[selectedSuccessor.id] = selectedSuccessor;
			deps.sessions.selectedChat = selectedSuccessor;
			deps.sessions.selectedChatId = selectedSuccessor.id;
			deps.composerState.inputText = 'Successor prompt';
			settings.resolve(true);
			await expect(submission).resolves.toBe('accepted');

			const request = route === 'run' ? mockRunChat : mockCreateQueuedInput;
			expect(request).toHaveBeenCalledOnce();
			expect(request.mock.calls[0][0]).toMatchObject({
				chatId: chat.id,
				expectedAgentId: 'claude',
				expectedAgentOwnershipEpoch: 'epoch-a',
				...(route === 'run' ? { command: 'Original A prompt' } : { content: 'Original A prompt' }),
			});
		},
	);

	it.each(['accepted', 'rejected'] as const)(
		'settles pending Script policy before a composer send: %s',
		async (outcome) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
			const controller = new ConversationSessionController(deps);
			deps.composerState.inputText = 'Keep this prompt until policy settles';
			const policyWrite = Promise.withResolvers<void>();
			trackScriptPolicyWrite('chat-1', policyWrite.promise);
			mockRunChat.mockResolvedValueOnce({
				success: true,
				commandType: 'agent-run',
				clientRequestId: 'request-1',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-05-14T00:00:00.000Z',
			});
			const submission = controller.submitForChat('chat-1');
			await flushPromises();
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Keep this prompt until policy settles');
			if (outcome === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Synthetic rejection', 'VALIDATION_FAILED'));
			expect(await submission).toBe(outcome);
			expect(mockRunChat).toHaveBeenCalledTimes(outcome === 'accepted' ? 1 : 0);
			if (outcome === 'rejected') {
				expect(deps.composerState.inputText).toBe('Keep this prompt until policy settles');
			}
		},
	);

	it.each(['accepted', 'rejected'] as const)(
		'keeps a held send editable without a duplicate or stale submission: %s',
		async (outcome) => {
			const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
			const controller = new ConversationSessionController(deps);
			deps.composerState.inputText = 'Original prompt';
			const policyWrite = Promise.withResolvers<void>();
			trackScriptPolicyWrite('chat-1', policyWrite.promise);
			const submission = controller.submitForChat('chat-1');
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Original prompt');
			await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
			const attachment = new File(['later attachment'], 'later.txt');
			deps.composerState.inputText = 'Later draft';
			deps.composerState.images = [attachment];
			deps.composerState.contentRevision += 2;
			expect(mockRunChat).not.toHaveBeenCalled();
			if (outcome === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
			expect(await submission).toBe(outcome === 'accepted' ? 'no-op' : 'rejected');
			expect(mockRunChat).not.toHaveBeenCalled();
			expect(deps.composerState.inputText).toBe('Later draft');
			expect(deps.composerState.images).toEqual([attachment]);
			expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		},
	);

	it('does not send a held prompt after source ownership changes', async () => {
		const { deps } = createDeps(createRunningChat({ agentId: 'codex', model: 'gpt-5.5' }));
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'Original prompt';
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const submission = controller.submitForChat('chat-1');
		deps.sessions.byId['chat-1'] = {
			...deps.sessions.byId['chat-1'],
			agentOwnershipEpoch: 'epoch-new',
		};
		policyWrite.resolve();
		await expect(submission).resolves.toBe('no-op');
		expect(mockRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('Original prompt');
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
	});

	it('enqueues only once for repeated Enter during a held policy change', async () => {
		const { deps } = createDeps(createRunningChat({ isProcessing: true }));
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'Queue once';
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		mockCreateQueuedInput.mockResolvedValueOnce({
			success: true,
			commandType: 'queue-entry-create',
			clientRequestId: 'request-1',
			chatId: 'chat-1',
			status: 'accepted',
			acceptedAt: '2026-08-04T00:00:00.000Z',
			entryId: 'entry-1',
			control: emptyControl(),
		});
		const submission = controller.submitForChat('chat-1');
		expect(deps.composerState.inputText).toBe('Queue once');
		await expect(controller.submitForChat('chat-1')).resolves.toBe('no-op');
		policyWrite.resolve();
		await expect(submission).resolves.toBe('accepted');
		expect(mockCreateQueuedInput).toHaveBeenCalledOnce();
	});

	it.each([
		{ policy: 'accepted', edit: false, expected: 'accepted' },
		{ policy: 'accepted', edit: true, expected: 'no-op' },
		{ policy: 'rejected', edit: false, expected: 'rejected' },
	] as const)(
		'gates steer on policy without losing the visible draft: $policy edit=$edit',
		async ({ policy, edit, expected }) => {
			const { deps } = createDeps(
				createRunningChat({ agentId: 'codex', model: 'gpt-5.5', isProcessing: true }),
			);
			const controller = new ConversationSessionController(deps);
			deps.composerState.inputText = 'Steer once';
			const policyWrite = Promise.withResolvers<void>();
			trackScriptPolicyWrite('chat-1', policyWrite.promise);
			mockSteerChat.mockResolvedValueOnce({
				success: true,
				commandType: 'steer',
				clientRequestId: 'request-1',
				steerAcknowledgement: 'confirmed',
				chatId: 'chat-1',
				turnId: 'turn-1',
				status: 'accepted',
				acceptedAt: '2026-08-10T00:00:00.000Z',
			});
			const submission = controller.submitComposerWithSteerPreference('chat-1');
			expect(deps.composerState.inputText).toBe('Steer once');
			await expect(controller.submitComposerWithSteerPreference('chat-1')).resolves.toBe('no-op');
			if (edit) {
				deps.composerState.inputText = 'Later steering draft';
				deps.composerState.contentRevision += 1;
			}
			if (policy === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
			await expect(submission).resolves.toBe(expected);
			expect(mockSteerChat).toHaveBeenCalledTimes(expected === 'accepted' ? 1 : 0);
			if (expected === 'accepted') expect(deps.composerState.inputText).toBe('');
			else expect(deps.composerState.inputText).toBe(edit ? 'Later steering draft' : 'Steer once');
		},
	);

	it.each([
		{ command: '/fork continue from here', policy: 'accepted' },
		{ command: '/fork continue from here', policy: 'rejected' },
		{ command: '/handoff continue from here', policy: 'accepted' },
		{ command: '/handoff continue from here', policy: 'rejected' },
	] as const)('gates source-chat slash commands on policy: $command $policy', async ({ command, policy }) => {
		const { deps } = createDeps(createRunningChat({ id: '123' }));
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = command;
		deps.ws.sendMessage = vi.fn(() => true);
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('123', policyWrite.promise);
		const isFork = command.startsWith('/fork');
		const response = {
			success: true as const,
			commandType: isFork ? ('fork-run' as const) : ('self-handoff' as const),
			clientRequestId: 'request-1',
			chatId: '456',
			turnId: 'turn-1',
			status: 'accepted' as const,
			acceptedAt: '2026-03-27T08:00:00.000Z',
			chat: createServerEntry('456'),
		};
		mockForkRunChat.mockResolvedValue(response);
		mockSelfHandoffRunChat.mockResolvedValue(response);
		const submission = controller.submitForChat('123');
		await expect(controller.submitForChat('123')).resolves.toBe('no-op');
		expect(deps.composerState.inputText).toBe(command);
		expect(mockForkRunChat).not.toHaveBeenCalled();
		expect(mockSelfHandoffRunChat).not.toHaveBeenCalled();
		if (policy === 'accepted') policyWrite.resolve();
		else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
		await expect(submission).resolves.toBe(policy);
		expect(mockForkRunChat).toHaveBeenCalledTimes(isFork && policy === 'accepted' ? 1 : 0);
		expect(mockSelfHandoffRunChat).toHaveBeenCalledTimes(!isFork && policy === 'accepted' ? 1 : 0);
		if (policy === 'rejected') expect(deps.composerState.inputText).toBe(command);
	});

	it('cancels a composer handoff when selection changes during a policy hold', async () => {
		const { deps } = createDeps(createRunningChat({ id: 'chat-1' }));
		const other = createRunningChat({ id: 'chat-2' });
		deps.sessions.byId[other.id] = other;
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = '/handoff continue from A';
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const submission = controller.submitForChat('chat-1');
		const otherAttachment = new File(['B attachment'], 'b.txt');
		deps.sessions.selectedChatId = other.id;
		deps.sessions.selectedChat = other;
		deps.composerState.inputText = 'B draft';
		deps.composerState.images = [otherAttachment];
		policyWrite.resolve();
		await expect(submission).resolves.toBe('no-op');
		expect(mockSelfHandoffRunChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('B draft');
		expect(deps.composerState.images).toEqual([otherAttachment]);
	});

	it('cancels preferred steer when selection changes during a policy hold', async () => {
		const { deps } = createDeps(createRunningChat({ id: 'chat-1', isProcessing: true }));
		const other = createRunningChat({ id: 'chat-2', isProcessing: true });
		deps.sessions.byId[other.id] = other;
		const controller = new ConversationSessionController(deps);
		deps.composerState.inputText = 'Steer from A';
		const policyWrite = Promise.withResolvers<void>();
		trackScriptPolicyWrite('chat-1', policyWrite.promise);
		const submission = controller.submitComposerWithSteerPreference('chat-1');
		deps.sessions.selectedChatId = other.id;
		deps.sessions.selectedChat = other;
		deps.composerState.inputText = 'B steering draft';
		policyWrite.resolve();
		await expect(submission).resolves.toBe('no-op');
		expect(mockSteerChat).not.toHaveBeenCalled();
		expect(deps.composerState.clearAfterSubmit).not.toHaveBeenCalled();
		expect(deps.composerState.inputText).toBe('B steering draft');
	});

	it.each(['accepted', 'rejected'] as const)(
		'waits for a source Script write before a non-selected transcript-menu fork: %s',
		async (outcome) => {
			const { deps } = createDeps(createRunningChat({ id: '123' }));
			deps.sessions.selectedChatId = 'other';
			const controller = new ConversationSessionController(deps);
			const policyWrite = Promise.withResolvers<void>();
			trackScriptPolicyWrite('123', policyWrite.promise);
			mockForkChat.mockResolvedValueOnce({ success: true, chat: createServerEntry('456') });
			const fork = controller.forkChat('123');
			await flushPromises();
			expect(mockForkChat).not.toHaveBeenCalled();
			if (outcome === 'accepted') policyWrite.resolve();
			else policyWrite.reject(new ApiError(400, 'Policy rejected', 'VALIDATION_FAILED'));
			await fork;
			expect(mockForkChat).toHaveBeenCalledTimes(outcome === 'accepted' ? 1 : 0);
		},
	);
});
