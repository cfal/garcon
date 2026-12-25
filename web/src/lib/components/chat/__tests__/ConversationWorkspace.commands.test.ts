import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import * as m from '$lib/paraglide/messages.js';
import ConversationWorkspaceEscapeHost from './ConversationWorkspaceEscapeHost.svelte';
import { forkRunChat, getChatExecutionControl, getChatMessages, stopChat } from '$lib/api/chats.js';
import { refinePrompt } from '$lib/api/prompt-refinement.js';
import { getGitRefs } from '$lib/api/git.js';
import type { ChatListEntry } from '$shared/chat-list';
import type { ForkRunCommandResponse } from '$shared/chat-command-contracts';
import type { RefinePromptResponse } from '$shared/prompt-refinement';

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

vi.mock('$lib/api/prompt-refinement.js', () => ({
	refinePrompt: vi.fn(),
}));

vi.mock('$lib/api/git.js', async (importOriginal) => {
	const actual = await importOriginal<typeof import('$lib/api/git.js')>();
	return { ...actual, getGitRefs: vi.fn() };
});

vi.mock('$lib/chat/sync/router.svelte.js', () => ({
	createEventRouter: vi.fn(),
}));

vi.mock('$lib/chat/sync/reconnect-coordinator.svelte', () => ({
	ChatReconnectCoordinator: class {
		constructor(_options: { onBackgroundMessages: unknown }) {}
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

const mockForkRunChat = vi.mocked(forkRunChat);
const mockRefinePrompt = vi.mocked(refinePrompt);
const mockGetChatMessages = vi.mocked(getChatMessages);
const mockGetChatExecutionControl = vi.mocked(getChatExecutionControl);
const mockStopChat = vi.mocked(stopChat);
const mockGetGitRefs = vi.mocked(getGitRefs);

function renderConversation(props: { transcriptViewId?: string; usePanelActions?: boolean } = {}) {
	return render(ConversationWorkspaceEscapeHost, props);
}

type MountedConversation = ReturnType<typeof renderConversation>;

const reloadDialog = () => screen.queryByRole('dialog', { name: m.sidebar_chats_reload_confirm_title() });
const navigatorDialog = () =>
	screen.queryByRole('dialog', { name: m.chat_user_message_navigator_title() });

async function mountConversation(
	props: { transcriptViewId?: string; usePanelActions?: boolean } = {},
): Promise<MountedConversation> {
	const view = renderConversation(props);
	await waitFor(() => expect(view.component.currentCommands()).not.toBeNull());
	return view;
}

async function hideConversation(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'Open test layer' }));
	await tick();
}

async function showConversation(): Promise<void> {
	window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
	await tick();
	await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Test dialog' })).toBeNull());
}

function settled(promise: Promise<unknown>): () => boolean {
	let done = false;
	void promise.then(
		() => (done = true),
		() => (done = true),
	);
	return () => done;
}

function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => (resolve = done));
	return { promise, resolve };
}

function forkedChat(chatId: string): ChatListEntry {
	return {
		id: chatId,
		parentChatId: 'chat-1',
		lineage: null,
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		title: 'Forked chat',
		projectPath: '/workspace/project',
		orderGroup: 'normal',
		tags: [],
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		agentOwnershipEpoch: 'epoch-1',
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
	};
}

async function submitFork(component: MountedConversation['component']) {
	await waitFor(() => expect(component.hasExecutionControl('chat-1')).toBe(true));
	await fireEvent.click(screen.getByRole('button', { name: 'Toggle processing' }));
	component.pushProcessing('chat-1', null);
	component.setDraftText('chat-1', '/fork continue in the child');
	await fireEvent.click(screen.getByRole('button', { name: 'Submit prompt' }));
	await waitFor(() => expect(mockForkRunChat).toHaveBeenCalledOnce());
	return mockForkRunChat.mock.calls[0][0];
}

function acceptedFork(request: Parameters<typeof forkRunChat>[0]): ForkRunCommandResponse {
	return {
		success: true,
		commandType: 'fork-run',
		clientRequestId: request.clientRequestId,
		chatId: request.chatId,
		turnId: 'turn-child',
		status: 'accepted',
		acceptedAt: '2026-01-01T00:00:00.000Z',
		chat: forkedChat(request.chatId),
	};
}

describe('ConversationWorkspace conversation commands', () => {
	beforeEach(() => {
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
		} as Awaited<ReturnType<typeof getChatMessages>>);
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
		mockGetGitRefs.mockResolvedValue({ refs: [] });
	});

	afterEach(() => {
		cleanup();
		document.body.innerHTML = '';
		localStorage.clear();
		vi.clearAllMocks();
	});

	it('withdraws every command when the conversation is gone', async () => {
		const { component } = await mountConversation();

		component.removeConversation();
		await tick();

		expect(component.currentCommands()).toBeNull();
	});

	describe('reload', () => {
		it('asks for confirmation while the conversation is shown and settles when the user cancels', async () => {
			const { component } = await mountConversation();

			const reloading = settled(component.currentCommands()!.reload('chat-1'));
			const dialog = await screen.findByRole('dialog', { name: m.sidebar_chats_reload_confirm_title() });
			await tick();
			expect(reloading()).toBe(false);

			await fireEvent.click(within(dialog).getByRole('button', { name: m.sidebar_actions_cancel() }));

			await waitFor(() => expect(reloading()).toBe(true));
			await waitFor(() => expect(reloadDialog()).toBeNull());
		});

		it('refuses a chat that is not the open one', async () => {
			const { component } = await mountConversation();

			await expect(component.currentCommands()!.reload('chat-other')).rejects.toThrow(
				m.sidebar_chats_reload_requires_open_chat(),
			);
			expect(reloadDialog()).toBeNull();
		});

		it('still asks for confirmation while the conversation is hidden', async () => {
			const { component } = await mountConversation();
			await hideConversation();

			const reloading = settled(component.currentCommands()!.reload('chat-1'));
			const dialog = await screen.findByRole('dialog', { name: m.sidebar_chats_reload_confirm_title() });

			expect(dialog).toBeTruthy();
			await fireEvent.click(within(dialog).getByRole('button', { name: m.sidebar_actions_cancel() }));
			await waitFor(() => expect(reloading()).toBe(true));
		});

		it('moves to the conversation that replaces it', async () => {
			const { component } = await mountConversation();
			const replaced = component.currentCommands();
			const replacedReload = settled(replaced!.reload('chat-1'));
			const dialog = await screen.findByRole('dialog', { name: m.sidebar_chats_reload_confirm_title() });
			await fireEvent.click(within(dialog).getByRole('button', { name: m.sidebar_actions_cancel() }));
			await waitFor(() => expect(replacedReload()).toBe(true));
			await waitFor(() => expect(reloadDialog()).toBeNull());

			component.replaceConversation();
			await tick();

			const replacement = component.currentCommands();
			expect(replacement).not.toBeNull();
			expect(replacement).not.toBe(replaced);
			const replacementReload = settled(replacement!.reload('chat-1'));
			await screen.findByRole('dialog', { name: m.sidebar_chats_reload_confirm_title() });
			await waitFor(() => expect(component.hasPanelActions()).toBe(true));
			expect(replacementReload()).toBe(false);
		});
	});

	describe('append to draft', () => {
		it('appends to the draft of the open chat while shown and while hidden', async () => {
			const { component } = await mountConversation();

			expect(component.currentCommands()!.appendToDraft('first block')).toBe('appended');
			await hideConversation();
			expect(component.currentCommands()!.appendToDraft('second block')).toBe('appended');

			expect(component.draftText('chat-1')).toBe('first block\n\nsecond block');
			await showConversation();
			expect(component.currentCommands()!.appendToDraft('first block')).toBe('duplicate');
		});

		it('moves to the conversation that replaces it', async () => {
			const { component } = await mountConversation();
			const replaced = component.currentCommands();
			expect(replaced!.appendToDraft('replaced block')).toBe('appended');

			component.replaceConversation();
			await tick();

			const replacement = component.currentCommands();
			expect(replacement).not.toBe(replaced);
			expect(replacement!.appendToDraft('replacement block')).toBe('appended');
			expect(component.draftText('chat-1')).toBe('replaced block\n\nreplacement block');
		});
	});

	describe('user message navigator', () => {
		it('opens while the conversation is shown and while it is hidden', async () => {
			const { component } = await mountConversation();

			component.currentCommands()!.openUserMessageNavigator();
			await screen.findByRole('dialog', { name: m.chat_user_message_navigator_title() });
			await fireEvent.keyDown(window, { key: 'Escape' });
			await waitFor(() => expect(navigatorDialog()).toBeNull());

			await hideConversation();
			component.currentCommands()!.openUserMessageNavigator();
			await screen.findByRole('dialog', { name: m.chat_user_message_navigator_title() });
		});

		it('moves to the conversation that replaces it', async () => {
			const { component } = await mountConversation();
			const replaced = component.currentCommands();
			await hideConversation();

			component.replaceConversation();
			await tick();

			const replacement = component.currentCommands();
			expect(replacement).not.toBe(replaced);
			replacement!.openUserMessageNavigator();
			await screen.findByRole('dialog', { name: m.chat_user_message_navigator_title() });
			expect(navigatorDialog()).toBeTruthy();
		});
	});

	describe('panel actions', () => {
		it('stay available while hidden and move to the conversation that replaces it', async () => {
			const { component } = await mountConversation();
			const replaced = component.currentCommands()!.panelActions;
			expect(component.hasPanelActions()).toBe(true);

			await hideConversation();
			expect(component.hasPanelActions()).toBe(true);

			component.replaceConversation();
			await tick();

			expect(component.hasPanelActions()).toBe(true);
			expect(component.currentCommands()!.panelActions).not.toBe(replaced);
		});
	});

	describe('fork reply identity', () => {
		it('runs only the forked child when acceptance precedes its processing push', async () => {
			const pending = deferred<ForkRunCommandResponse>();
			mockForkRunChat.mockReturnValueOnce(pending.promise);
			const { component } = await mountConversation({ transcriptViewId: 'gen-1' });
			const request = await submitFork(component);

			pending.resolve(acceptedFork(request));
			await waitFor(() => expect(component.openedForks()).toEqual([request.chatId]));
			await tick();

			expect(component.processingPhase(request.chatId)).toBe('running');
			expect(component.processingPhase('chat-1')).toBe('idle');

			component.pushProcessing(request.chatId, 'running');
			await tick();

			expect(component.processingPhase(request.chatId)).toBe('running');
			expect(component.processingPhase('chat-1')).toBe('idle');
		});

		it('does not revive the selected parent when the child fails before acceptance', async () => {
			const pending = deferred<ForkRunCommandResponse>();
			mockForkRunChat.mockReturnValueOnce(pending.promise);
			const { component } = await mountConversation({ transcriptViewId: 'gen-1' });
			const request = await submitFork(component);

			component.failTurn(request.chatId, 'turn-child');
			pending.resolve(acceptedFork(request));
			await waitFor(() => expect(component.openedForks()).toEqual([request.chatId]));
			await tick();

			expect(component.processingPhase(request.chatId)).toBe('idle');
			expect(component.processingPhase('chat-1')).toBe('idle');
		});
	});

	describe('queued refinement identity', () => {
		it('aborts on an agent-only switch and ignores the late refined text', async () => {
			mockGetChatExecutionControl.mockResolvedValueOnce({
				success: true,
				chatId: 'chat-1',
				control: {
					serverInstanceId: 'server-instance-test',
					queue: {
						entries: [{
							id: 'entry-1',
							content: 'Original queued text',
							kind: 'turn',
							attachments: [],
							revision: 1,
							createdAt: '2026-01-01T00:00:00.000Z',
							updatedAt: '2026-01-01T00:00:00.000Z',
						}],
						steeringEntryId: null,
						recentlyDispatched: [],
						pause: null,
						reorderRevision: 0,
					},
					version: 0,
					updatedAt: null,
				},
			});
			const pending = deferred<RefinePromptResponse>();
			mockRefinePrompt.mockReturnValueOnce(pending.promise);
			const { component } = await mountConversation({ usePanelActions: true });
			await fireEvent.click(await screen.findByRole('button', { name: m.chat_queue_edit_message() }));
			const textarea = await screen.findByRole<HTMLTextAreaElement>('textbox', {
				name: m.chat_queue_edit_message(),
			});
			await fireEvent.click(screen.getByRole('button', { name: m.prompt_refinement_refine() }));
			const signal = mockRefinePrompt.mock.calls[0][1]?.signal;

			await fireEvent.click(screen.getByRole('button', { name: 'Use Codex' }));
			await waitFor(() => expect(signal?.aborted).toBe(true));
			pending.resolve({ success: true, refinedPrompt: 'Late refined text' });
			await pending.promise;
			await tick();
			await Promise.resolve();

			expect(component.selectedAgentId()).toBe('codex');
			expect(textarea.value).toBe('Original queued text');
			expect(textarea.readOnly).toBe(false);
		});
	});
});
