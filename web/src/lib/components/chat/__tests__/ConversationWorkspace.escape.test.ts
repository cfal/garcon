import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';

import ConversationWorkspaceEscapeHost from './ConversationWorkspaceEscapeHost.svelte';
import { getChatExecutionControl, getChatMessages, stopChat } from '$lib/api/chats.js';
import { getChatScriptPolicy, setChatScriptPermissions } from '$lib/api/script-permissions';
import type { ChatScriptPolicySnapshot } from '$shared/script-permissions';
import { scriptPolicyFixture } from '../../../../test/script-policy';
import { getGitRefs, type GitQuickSummaryReady } from '$lib/api/git.js';
import { ToolResultMessage, type ScriptResultContent } from '$shared/chat-types';
import type { AppShellStore } from '$lib/stores/app-shell.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { ScriptPermissionDenialNavigationController } from '$lib/chat/conversation/script-permission-denial-navigation.svelte.js';
import type { TranscriptMessage } from '$shared/chat-view';
import type { ProjectResolutionResponse, ProjectTarget } from '$shared/project-resolution';
import { CommitController } from '$lib/git/commit/commit-controller.svelte.js';
import { GitQuickSummaryStore } from '$lib/git/surface/git-quick-summary.svelte.js';
import { createGitSurfaceTestDeps } from '$lib/git/__tests__/git-surface-test-deps.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
import { ConversationSessionController } from '$lib/chat/conversation/conversation-session-controller.svelte.js';
import { mountConversationRouter } from '$lib/chat/conversation/conversation-router-adapter.svelte.js';
import { playCompletionSound } from '$lib/notifications/completion-sound.js';
import type { ChatDraftAppend } from '$lib/chat/composer/chat-draft-append.js';

vi.mock('$lib/notifications/completion-sound.js', () => ({ playCompletionSound: vi.fn() }));

type BackgroundMessagesHandler = (
	chatId: string,
	transcriptViewId: string,
	messages: TranscriptMessage[],
	firstOrdinal: number,
	lastOrdinal: number,
) => boolean;

const reconnectHarness = vi.hoisted(() => ({
	onBackgroundMessages: null as BackgroundMessagesHandler | null,
}));

vi.mock('$lib/api/chats.js', () => ({
	compactChat: vi.fn(),
	createQueuedInput: vi.fn(),
	deleteQueuedInput: vi.fn(),
	forkChat: vi.fn(),
	forkRunChat: vi.fn(),
	selfHandoffRunChat: vi.fn(),
	getChatMessages: vi.fn(),
	getChatExecutionControl: vi.fn(),
	interruptAndSendChat: vi.fn(),
	pauseChatQueue: vi.fn(),
	resumeChatQueue: vi.fn(),
	runChat: vi.fn(),
	steerChat: vi.fn(),
	steerQueuedEntry: vi.fn(),
	sendPermissionDecision: vi.fn(),
	startChat: vi.fn(),
	stopChat: vi.fn(),
	replaceQueuedInput: vi.fn(),
	updateChatModel: vi.fn(),
	updateExecutionSettings: vi.fn(),
}));

vi.mock('$lib/api/script-permissions', () => ({
	getChatScriptPolicy: vi.fn(),
	setChatScriptPermissions: vi.fn(),
}));

vi.mock('$lib/api/git.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/git.js')>();
	return { ...actual, getGitRefs: vi.fn() };
});

vi.mock('$lib/chat/conversation/conversation-router-adapter.svelte.js', () => ({
	mountConversationRouter: vi.fn(),
}));

vi.mock('$lib/ws/reconnect-coordinator.svelte', () => ({
	ChatReconnectCoordinator: class {
		constructor(options: { onBackgroundMessages: BackgroundMessagesHandler }) {
			reconnectHarness.onBackgroundMessages = options.onBackgroundMessages;
		}

		mount(): void {}
	},
}));

vi.mock('$lib/components/chat/transcript/ConversationFeed.svelte', async () => ({
	default: (await import('../transcript/__tests__/ConversationFeedStub.svelte')).default,
}));

vi.mock('$lib/components/chat/composer/PromptComposer.svelte', async () => ({
	default: (await import('../composer/__tests__/PromptComposerStub.svelte')).default,
}));

vi.mock('$lib/components/git/NewBranchModal.svelte', async () => ({
	default: (await import('./GenericStub.svelte')).default,
}));

vi.mock('$lib/components/chat/queue/QueueControls.svelte', async () => ({
	default: (await import('../queue/__tests__/QueueControlsCapabilityStub.svelte')).default,
}));

vi.mock('$lib/components/chat/queue/QueuedInputEditorDialog.svelte', async () => ({
	default: (await import('./GenericStub.svelte')).default,
}));

const mockGetChatMessages = vi.mocked(getChatMessages);
const mockGetChatExecutionControl = vi.mocked(getChatExecutionControl);
const mockStopChat = vi.mocked(stopChat);
const mockGetGitRefs = vi.mocked(getGitRefs);
const mockGetChatScriptPolicy = vi.mocked(getChatScriptPolicy);
const mockSetChatScriptPermissions = vi.mocked(setChatScriptPermissions);
const scriptPolicySnapshot: ChatScriptPolicySnapshot = {
	chatId: 'chat-1',
	transcriptViewId: 'gen-1',
	agentOwnershipEpoch: 'epoch-1',
	policyRevision: 'policy-1',
	chatScriptPermissions: 'executor',
	ceiling: scriptPolicyFixture('allow'),
	effective: scriptPolicyFixture('allow'),
	approval: null,
	sessionGrants: [],
	activities: [],
};

describe('ConversationWorkspace Escape abort handling', () => {
	it.each(['conversation', 'literal', null] as const)('gates sibling prose and completion sounds with %s policy', async (executionPolicy) => {
		const submit = vi.spyOn(ConversationSessionController.prototype, 'submitForChat').mockResolvedValue('accepted');
		let registeredSubmit!: (message: string) => Promise<boolean>;
		let registeredAppend!: ChatDraftAppend;
		try {
			render(ConversationWorkspaceEscapeHost, {
				executionPolicy,
				onRegisterSubmit: fn => { registeredSubmit = fn; },
				onRegisterAppendToDraft: fn => { registeredAppend = fn; },
			});
			await waitFor(() => expect(registeredSubmit).toBeTypeOf('function'));
			expect(await registeredSubmit('Address this comment: $(printf review)')).toBe(executionPolicy === 'conversation');
			expect(registeredAppend('```text\nfile selection\n```')).toBe(executionPolicy === 'conversation' ? 'appended' : 'unavailable');
			expect(submit).toHaveBeenCalledTimes(executionPolicy === 'conversation' ? 1 : 0);
			const router = vi.mocked(mountConversationRouter).mock.calls.at(-1)?.[0];
			if (!router) throw new Error('Expected conversation router registration');
			router.notifyCompletion('chat-1');
			expect(playCompletionSound).toHaveBeenCalledTimes(executionPolicy === 'conversation' ? 1 : 0);
			router.notifyCompletion('unknown-chat');
			expect(playCompletionSound).toHaveBeenCalledTimes(executionPolicy === 'conversation' ? 1 : 0);
		} finally {
			submit.mockRestore();
		}
	});
	beforeEach(() => {
		reconnectHarness.onBackgroundMessages = null;
		mockGetChatMessages.mockResolvedValue({
			historyState: { kind: 'complete' },
			chatId: 'chat-1',
			transcriptViewId: 'gen-1',
			messages: [],
			lastOrdinal: 0,
			pageOldestOrdinal: 0,
			pageNewestOrdinal: 0,
			nextBeforeOrdinal: null,
			hasMore: false,
			limit: 50,
			resendCandidates: [],
		});
		mockGetChatExecutionControl.mockResolvedValue({
			success: true,
			chatId: 'chat-1',
			control: {
				serverInstanceId: 'server-instance-test',
				queue: {
					entries: [],
					steeringEntryId: null,
					recentlyDispatched: [],
					pause: null,
					reorderRevision: 0,
				},
				version: 0,
				updatedAt: null,
			},
		});
		mockStopChat.mockResolvedValue({
			success: true,
			outcome: 'interrupt-requested',
			commandType: 'stop',
			clientRequestId: 'cmd-stop',
			status: 'accepted',
			acceptedAt: '2026-01-01T00:00:00.000Z',
			control: {
				serverInstanceId: 'server-instance-test',
				queue: {
					entries: [],
					steeringEntryId: null,
					recentlyDispatched: [],
					pause: null,
					reorderRevision: 0,
				},
				version: 0,
				updatedAt: null,
			},
		});
		mockGetGitRefs.mockReset();
		mockGetGitRefs.mockResolvedValue({ refs: [] });
		mockGetChatScriptPolicy.mockResolvedValue(scriptPolicySnapshot);
		mockSetChatScriptPermissions.mockImplementation(async (request) => ({
			...scriptPolicySnapshot,
			chatScriptPermissions: request.chatScriptPermissions,
			policyRevision: 'policy-2',
		}));
	});

	it('saves the composer Script choice with the live policy fences', async () => {
		const loaded = Promise.withResolvers<ChatScriptPolicySnapshot>();
		mockGetChatScriptPolicy.mockReturnValue(loaded.promise);
		render(ConversationWorkspaceEscapeHost, { transcriptViewId: 'gen-1', policyConnected: true });
		const change = await screen.findByTestId('composer-script-change');
		expect(change).toHaveProperty('disabled', true);
		await fireEvent.click(change);
		expect(mockSetChatScriptPermissions).not.toHaveBeenCalled();
		loaded.resolve(scriptPolicySnapshot);
		await waitFor(() => expect(screen.getByTestId('composer-script-disabled').textContent).toBe('false'));
		expect(screen.getByTestId('composer-script-reset-key').textContent).toContain('gen-1');
		await fireEvent.click(change);
		await waitFor(() => expect(screen.getByTestId('composer-script-value').textContent).toBe('off'));
		expect(screen.getByTestId('composer-script-reset-key').textContent).toContain('policy-2');
		expect(mockSetChatScriptPermissions).toHaveBeenCalledExactlyOnceWith(
			{
				chatId: 'chat-1',
				transcriptViewId: 'gen-1',
				agentOwnershipEpoch: 'epoch-1',
				policyRevision: 'policy-1',
				chatScriptPermissions: 'off',
			},
			expect.any(AbortSignal),
		);
	});

	it('retains the confirmed Script choice and reports a failed composer save', async () => {
		const notifications = createNotificationsStore();
		mockSetChatScriptPermissions.mockRejectedValue(new Error('Synthetic policy save failure'));
		render(ConversationWorkspaceEscapeHost, { transcriptViewId: 'gen-1', notifications, policyConnected: true });
		const change = await screen.findByTestId('composer-script-change');
		await waitFor(() => expect(change).toHaveProperty('disabled', false));
		await fireEvent.click(change);
		await waitFor(() => expect(notifications.items.map((item) => item.message)).toContain('Synthetic policy save failure'));
		expect(screen.getByTestId('composer-script-value').textContent).toBe('executor');
		expect(mockGetChatScriptPolicy).toHaveBeenCalledTimes(2);
	});

	it('opens an already fresh Script snapshot without another read', async () => {
		render(ConversationWorkspaceEscapeHost, { transcriptViewId: 'gen-1', policyConnected: true });
		const open = await screen.findByTestId('composer-script-open');
		await waitFor(() => expect(open).toHaveProperty('disabled', false));
		expect(mockGetChatScriptPolicy).toHaveBeenCalledOnce();
		await fireEvent.click(open);
		await tick();
		expect(mockGetChatScriptPolicy).toHaveBeenCalledOnce();
	});

	it('retries a failed initial Script policy read without switching chats', async () => {
		mockGetChatScriptPolicy
			.mockRejectedValueOnce(new Error('Synthetic initial policy failure'))
			.mockResolvedValueOnce(scriptPolicySnapshot);
		render(ConversationWorkspaceEscapeHost, { transcriptViewId: 'gen-1', policyConnected: true });
		await waitFor(() => expect(screen.getByTestId('composer-script-error').textContent).toContain('Synthetic initial policy failure'));
		const refresh = screen.getByTestId('composer-script-refresh');
		expect(refresh).toHaveProperty('disabled', false);
		await fireEvent.click(refresh);
		await waitFor(() => expect(screen.getByTestId('composer-script-disabled').textContent).toBe('false'));
		expect(mockGetChatScriptPolicy).toHaveBeenCalledTimes(2);
		expect(screen.getByTestId('composer-script-error').textContent).toBe('');
	});

	it('aborts and ignores a pending Script save when the chat changes executor', async () => {
		const saved = Promise.withResolvers<ChatScriptPolicySnapshot>();
		mockSetChatScriptPermissions.mockReturnValue(saved.promise);
		const { component } = render(ConversationWorkspaceEscapeHost, {
			transcriptViewId: 'gen-1',
			policyConnected: true,
		});
		const change = await screen.findByTestId('composer-script-change');
		await waitFor(() => expect(change).toHaveProperty('disabled', false));
		await fireEvent.click(change);
		await waitFor(() => expect(mockSetChatScriptPermissions).toHaveBeenCalledOnce());
		expect(screen.getByTestId('composer-script-busy').textContent).toBe('true');
		expect(change).toHaveProperty('disabled', false);
		const signal = mockSetChatScriptPermissions.mock.calls[0][1];
		component.moveChatExecutor('executor-2');
		await waitFor(() => expect(signal.aborted).toBe(true));
		await waitFor(() => expect(mockGetChatScriptPolicy).toHaveBeenCalledTimes(2));
		saved.resolve({ ...scriptPolicySnapshot, chatScriptPermissions: 'off' });
		await saved.promise;
		await tick();
		await waitFor(() => expect(screen.getByTestId('composer-script-disabled').textContent).toBe('false'));
		expect(screen.getByTestId('composer-script-value').textContent).toBe('executor');
		expect(screen.getByTestId('composer-script-reset-key').textContent).toContain('executor-2');
	});

	it('patches activity for a tool-only background reconnect batch', () => {
		const patchActivity = vi.fn();
		render(ConversationWorkspaceEscapeHost, { onPatchActivity: patchActivity });
		const onBackgroundMessages = reconnectHarness.onBackgroundMessages;
		if (!onBackgroundMessages) throw new Error('Expected reconnect background message handler');
		const timestamp = '2026-01-01T00:00:01.000Z';

		expect(
			onBackgroundMessages(
				'chat-background',
				'view-background',
				[
					{
						ordinal: 1,
						message: new ToolResultMessage(timestamp, 'tool-1', { content: 'result' }, false),
					},
				],
				1,
				1,
			),
		).toBe(true);
		expect(patchActivity).toHaveBeenCalledWith('chat-background', timestamp);
	});

	it.each(['/other', '/workspace/project'])('opens busy quick Commit without a summary, notifying only for a different target (%s)', async (projectPath) => {
		const commit = new CommitController(createGitSurfaceTestDeps());
		const quickSummary = new GitQuickSummaryStore();
		const notifications = createNotificationsStore();

		const onOpenCommit = vi.fn(async () => {});
		render(ConversationWorkspaceEscapeHost, { commit, quickSummary, onOpenCommit, notifications });
		expect(commit.target.selectProject({ executorId: 'local', projectPath })).toBe(true);
		commit.message = 'Retained draft';
		commit.isGeneratingMessage = true;

		await fireEvent.click(screen.getByRole('button', { name: 'Open quick commit' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Open quick commit' }));

		expect(onOpenCommit).toHaveBeenCalledWith('commit', 'window-main');
		expect(commit.target.requestTarget).toEqual({ executorId: 'local', projectPath });
		expect(commit.message).toBe('Retained draft');
		expect(commit.isGeneratingMessage).toBe(true);
		expect(notifications.items).toHaveLength(projectPath === '/other' ? 1 : 0);
		quickSummary.destroy();
	});

	it('does not publish branch state after the initiating surface loses command ownership', async () => {
		let resolveProject!: (value: ProjectResolutionResponse) => void;
		let target!: ProjectTarget;
		const fetchProjectResolution = vi.fn((requestedTarget: ProjectTarget) => {
			target = requestedTarget;
			return new Promise<ProjectResolutionResponse>((resolve) => {
				resolveProject = resolve;
			});
		});
		const { component } = render(ConversationWorkspaceEscapeHost, { fetchProjectResolution });

		await fireEvent.click(screen.getByRole('button', { name: 'Open branch dropdown' }));
		await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledOnce());
		await fireEvent.click(screen.getByRole('button', { name: 'Move command ownership' }));
		resolveProject({
			target,
			resolution: { kind: 'available', effectiveProjectKey: target.projectPath },
		});
		await component.waitForBranchAction();

		expect(screen.getByTestId('branch-dropdown-open').textContent).toBe('false');
		expect(mockGetGitRefs).not.toHaveBeenCalled();
	});

	it('does not resurrect a branch action after command ownership leaves and returns', async () => {
		let resolveProject!: (value: ProjectResolutionResponse) => void;
		let target!: ProjectTarget;
		const fetchProjectResolution = vi.fn((requestedTarget: ProjectTarget) => {
			target = requestedTarget;
			return new Promise<ProjectResolutionResponse>((resolve) => {
				resolveProject = resolve;
			});
		});
		const { component } = render(ConversationWorkspaceEscapeHost, { fetchProjectResolution });

		await fireEvent.click(screen.getByRole('button', { name: 'Open branch dropdown' }));
		await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledOnce());
		await fireEvent.click(screen.getByRole('button', { name: 'Move command ownership' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Restore command ownership' }));
		resolveProject({
			target,
			resolution: { kind: 'available', effectiveProjectKey: target.projectPath },
		});
		await component.waitForBranchAction();

		expect(screen.getByTestId('branch-dropdown-open').textContent).toBe('false');
		expect(mockGetGitRefs).not.toHaveBeenCalled();
	});

	it('keeps a branch action owned when focus repeats within the same surface', async () => {
		let resolveProject!: (value: ProjectResolutionResponse) => void;
		let target!: ProjectTarget;
		const fetchProjectResolution = vi.fn((requestedTarget: ProjectTarget) => {
			target = requestedTarget;
			return new Promise<ProjectResolutionResponse>((resolve) => {
				resolveProject = resolve;
			});
		});
		render(ConversationWorkspaceEscapeHost, { fetchProjectResolution });

		await fireEvent.click(screen.getByRole('button', { name: 'Open branch dropdown' }));
		await waitFor(() => expect(fetchProjectResolution).toHaveBeenCalledOnce());
		await fireEvent.click(screen.getByRole('button', { name: 'Refocus command surface' }));
		resolveProject({
			target,
			resolution: { kind: 'available', effectiveProjectKey: target.projectPath },
		});

		await waitFor(() =>
			expect(screen.getByTestId('branch-dropdown-open').textContent).toBe('true'),
		);
		expect(mockGetGitRefs).toHaveBeenCalledOnce();
	});

	it('opens create branch after the selector closes its branch dropdown', async () => {
		const fetchProjectResolution = vi.fn(async (target: ProjectTarget) => ({
			target,
			resolution: { kind: 'available' as const, effectiveProjectKey: target.projectPath },
		}));
		render(ConversationWorkspaceEscapeHost, { fetchProjectResolution });

		await fireEvent.click(screen.getByRole('button', { name: 'Open branch dropdown' }));
		await waitFor(() =>
			expect(screen.getByTestId('branch-dropdown-open').textContent).toBe('true'),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Create new branch' }));

		await waitFor(() =>
			expect(screen.getByTestId('new-branch-dialog-open').textContent).toBe('true'),
		);
		expect(fetchProjectResolution).toHaveBeenCalledTimes(2);
	});

	afterEach(() => {
		cleanup();
		document.body.innerHTML = '';
		vi.clearAllMocks();
	});

	it('does not abort while another layer owns Escape', async () => {
		render(ConversationWorkspaceEscapeHost);

		await fireEvent.click(screen.getByRole('button', { name: 'Open test layer' }));

		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(mockStopChat).not.toHaveBeenCalled();
		expect(screen.queryByRole('dialog', { name: 'Test dialog' })).toBeNull();

		await fireEvent.keyDown(window, { key: 'Escape' });

		await waitFor(() => expect(mockStopChat).toHaveBeenCalledTimes(1));
		expect(mockStopChat.mock.calls[0]?.[0]).toMatchObject({
			chatId: 'chat-1',
			agentId: 'claude',
		});
	});

	it.each(['keyboard', 'pointer'] as const)('lets only a %s-focused Git tooltip own Escape before stopping the chat', async (interaction) => {
		const quickSummary = new GitQuickSummaryStore({
			getSummary: vi.fn().mockResolvedValue({
				status: 'ready', project: '/workspace/project', branch: 'main',
				hasChanges: true, hasUntracked: true, diffStats: { additions: 0, deletions: 0 },
			} satisfies GitQuickSummaryReady),
		});
		try {
			quickSummary.setVisibleProjects([{ executorId: 'local', projectPath: '/workspace/project', isProcessing: true }]);
			render(ConversationWorkspaceEscapeHost, { gitControls: true, quickSummary });
			const button = await screen.findByRole('button', { name: /^Commit/ });
			const focusTarget = interaction === 'keyboard' ? button : screen.getByRole('button', { name: 'Abort' });
			focusTarget.focus();
			if (interaction === 'pointer') await fireEvent.pointerEnter(button, { pointerType: 'mouse' });
			await screen.findByRole('tooltip');
			expect(document.activeElement).toBe(focusTarget);
			await fireEvent.keyDown(focusTarget, { key: 'Escape' });
			await waitFor(() => expect(screen.queryByRole('tooltip')).toBeNull());
			if (interaction === 'keyboard') {
				expect(mockStopChat).not.toHaveBeenCalled();
				await fireEvent.keyDown(button, { key: 'Escape' });
			}
			await waitFor(() => expect(mockStopChat).toHaveBeenCalledOnce());
		} finally {
			quickSummary.destroy();
		}
	});

	it('derives queued steering from the selected agent capability and processing state', async () => {
		render(ConversationWorkspaceEscapeHost);

		expect(screen.getByTestId('queue-can-steer').textContent).toBe('true');
		await fireEvent.click(screen.getByRole('button', { name: 'Toggle processing' }));
		await waitFor(() => expect(screen.getByTestId('queue-can-steer').textContent).toBe('false'));

		await fireEvent.click(screen.getByRole('button', { name: 'Use Codex' }));
		expect(screen.getByTestId('queue-can-steer').textContent).toBe('false');
		await fireEvent.click(screen.getByRole('button', { name: 'Toggle processing' }));
		await waitFor(() => expect(screen.getByTestId('queue-can-steer').textContent).toBe('true'));

		await fireEvent.click(screen.getByRole('button', { name: 'Use unsupported agent' }));
		await waitFor(() => expect(screen.getByTestId('queue-can-steer').textContent).toBe('false'));
	});

	it.each([true, false])('retires a pending return after deleting the switch with a remaining source entry = %s', async (keepSource) => {
		render(ConversationWorkspaceEscapeHost);
		const router = vi.mocked(mountConversationRouter).mock.calls.at(-1)?.[0];
		if (!router) throw new Error('Expected a mounted workspace');
		const { conversationUi, agentState } = router;
		const source = {
			agentId: 'claude', executorId: 'local', projectPath: '/workspace/project', model: 'sonnet',
			apiProviderId: null, modelEndpointId: null, modelProtocol: null,
			permissionMode: 'default' as const, thinkingMode: 'none' as const,
			agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		};
		const head = {
			id: 'source', content: 'Earlier input', kind: 'turn' as const, attachments: [], owner: source,
			revision: 1, createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
		};
		const tail = {
			...head, id: 'switch', owner: { agentId: 'codex', executorId: 'local', model: 'next' },
		};
		const update = (version: number, switching: boolean) => {
			conversationUi.setExecutionControlFromLiveUpdate('chat-1', {
				serverInstanceId: 'server-instance-test', version, updatedAt: null,
				queue: {
					entries: [...(keepSource ? [head] : []), ...(switching ? [tail] : [])],
					recentlyDispatched: [], steeringEntryId: null, pause: null, reorderRevision: 0,
				},
			});
		};
		update(1, true);
		await waitFor(() => expect(agentState.agentId).toBe('codex'));
		conversationUi.pendingAgentHandoffs.set('chat-1', {
			selection: source, request: { expectedAgentOwnershipEpoch: 'epoch-1', target: source },
		});
		await waitFor(() => expect(agentState.agentId).toBe('claude'));
		expect(conversationUi.pendingAgentHandoffs.get('chat-1')).not.toBeNull();
		update(2, false);
		await waitFor(() => expect(conversationUi.pendingAgentHandoffs.get('chat-1')).toBeNull());
	});

	it('uses the submit classifier processing predicate for composer queue mode', async () => {
		render(ConversationWorkspaceEscapeHost);

		expect(screen.getByTestId('composer-requires-queued-submission').textContent).toBe('true');
		await fireEvent.click(screen.getByRole('button', { name: 'Set draft status' }));

		await waitFor(() =>
			expect(screen.getByTestId('composer-requires-queued-submission').textContent).toBe('false'),
		);
	});

	it('does not abort when an Escape handler already prevented default', async () => {
		render(ConversationWorkspaceEscapeHost);

		const event = new KeyboardEvent('keydown', {
			key: 'Escape',
			bubbles: true,
			cancelable: true,
		});
		event.preventDefault();
		window.dispatchEvent(event);

		expect(mockStopChat).not.toHaveBeenCalled();
	});

	it('routes the configurable expanded composer command as a monotonic request', async () => {
		render(ConversationWorkspaceEscapeHost);
		const request = screen.getByTestId('composer-editor-open-request');
		const open = new KeyboardEvent('keydown', {
			key: 'e',
			ctrlKey: true,
			shiftKey: true,
			bubbles: true,
			cancelable: true,
		});

		window.dispatchEvent(open);

		expect(open.defaultPrevented).toBe(true);
		await waitFor(() => expect(request.textContent).toBe('1'));

		window.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'e',
				ctrlKey: true,
				shiftKey: true,
				repeat: true,
			}),
		);
		expect(request.textContent).toBe('1');
	});

	it('does not open the composer editor underneath a top modal', async () => {
		render(ConversationWorkspaceEscapeHost);
		await fireEvent.click(screen.getByRole('button', { name: 'Open test layer' }));

		window.dispatchEvent(
			new KeyboardEvent('keydown', {
				key: 'e',
				ctrlKey: true,
				shiftKey: true,
				bubbles: true,
				cancelable: true,
			}),
		);

		expect(screen.getByTestId('composer-editor-open-request').textContent).toBe('0');
	});

	it('routes repeat-open from the presented composer editor chrome while Chat is inert', async () => {
		render(ConversationWorkspaceEscapeHost);
		await fireEvent.click(screen.getByRole('button', { name: 'Open composer editor layer' }));
		const chrome = screen.getByRole('button', { name: 'Composer editor chrome' });

		for (const expectedRequest of ['1', '2']) {
			const open = new KeyboardEvent('keydown', {
				key: 'e',
				ctrlKey: true,
				shiftKey: true,
				bubbles: true,
				cancelable: true,
			});
			chrome.dispatchEvent(open);

			expect(open.defaultPrevented).toBe(true);
			await waitFor(() =>
				expect(screen.getByTestId('composer-editor-open-request').textContent).toBe(
					expectedRequest,
				),
			);
		}
	});

	it('opens executor rules for the current chat and retires the link on stop', async () => {
		const openSettings = vi.fn();
		const navigation = new ScriptPermissionDenialNavigationController({
			appShell: { openSettings } satisfies Pick<AppShellStore, 'openSettings'>,
			executors: new ExecutorsStore(),
		});
		const content: ScriptResultContent = {
			type: 'garcon-script-result',
			requestViewId: 'view-1',
			requestOrdinal: 2,
			status: 'error',
			returnKind: 'silent',
			effectCount: 0,
			denialCause: 'rule',
		};

		render(ConversationWorkspaceEscapeHost, {
			permissionNavigation: navigation,
			transcriptViewId: 'view-1',
			denialContent: content,
		});

		const button = await screen.findByRole('button', {
			name: "Review executor Script rules",
		});
		await fireEvent.click(button);
		expect(openSettings).toHaveBeenCalledWith('executors',{section:'executors',executorId:'local'});

		await fireEvent.click(screen.getByRole('button', { name: 'Set draft status' }));
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Script permissions' })).toBeNull(),
		);
		await waitFor(() =>
			expect(
				screen.queryByRole('button', { name: "Review executor Script rules" }),
			).toBeNull(),
		);
	});
});
