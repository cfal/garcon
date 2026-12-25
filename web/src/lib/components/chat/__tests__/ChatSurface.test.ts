import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ConversationCommandsRegistry } from '$lib/app/conversation-commands.svelte.js';
import { conversationTestPort } from './chat-surface-conversation-test-port.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import * as m from '$lib/paraglide/messages.js';
import ChatSurface from '../ChatSurface.svelte';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import type { WorkspaceChatActions } from '$lib/context';

const { sessions, executors, workspace } = vi.hoisted(() => ({
	executors: {
		gitAvailable: vi.fn(() => true),
		isReady: () => true,
	} satisfies Pick<ExecutorsStore, 'gitAvailable' | 'isReady'>,
	workspace: { focusMobileSingleton: vi.fn(async () => {}) } satisfies Pick<
		WorkspaceCoordinator,
		'focusMobileSingleton'
	>,
	sessions: {
		selectedChat: null as ChatSessionRecord | null,
		get selectedChatId() {
			return this.selectedChat?.id ?? null;
		},
		chatForPresentation(chatId: string) {
			return this.selectedChat?.id === chatId ? this.selectedChat : null;
		},
		isLoadingChats: false,
		setSelectedChatId: vi.fn(),
		isArchiveMutationPending: vi.fn(() => false),
	} satisfies Pick<ChatSessionsStore,
		| 'selectedChat'
		| 'selectedChatId'
		| 'chatForPresentation'
		| 'isLoadingChats'
		| 'setSelectedChatId'
		| 'isArchiveMutationPending'
	>,
}));

vi.mock('$lib/context', () => ({
	getChatSessions: () => sessions,
	getAppShell: () => ({ requestComposerFocus: vi.fn() }),
	getConversationPanels: () => ({ composerPanel: null }),
	getModelCatalog: () => ({
		forExecutor() {
			return this;
		},
		supportsFork: () => true,
		supportsForkWhileRunning: () => false,
		supportsUpdateProjectPath: () => true,
	}),
	getOptionalTransientLayers: () => null,
	getWorkspaceCoordinator: () => workspace,
	getConversationCommands: () => conversationCommands,
	getExecutors: () => executors,
	getGitViewLauncher: () => ({
		openHistory: vi.fn(),
		openCompare: vi.fn(),
	}),
}));

vi.mock('$lib/components/chat/ConversationWorkspace.svelte', async () => ({
	default: (await import('./ChatSurfaceConversationTestStub.svelte')).default,
}));

const conversationCommands = new ConversationCommandsRegistry();

function chat(): ChatSessionRecord {
	return {
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		projectPath: '/workspace/project',
		orderGroup: 'normal',
		title: 'Chat',
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'draft',
		agentOwnershipEpoch: null,
		tags: [],
	};
}

function props(isMobile = true, isVisible = true, isInteractive = true) {
	return { isMobile, isVisible, isInteractive };
}

describe('ChatSurface mobile toolbar', () => {
	it('opens parent editing for the mobile toolbar chat without native reload support', async () => {
		sessions.selectedChat = { ...chat(), status: 'running' };
		const chatActions = {
			requestParent: vi.fn(), requestDelete: vi.fn(), requestRename: vi.fn(), requestDetails: vi.fn(),
			requestShare: vi.fn(), requestProjectPath: vi.fn(), toggleArchive: vi.fn(), configurePreambles: vi.fn(),
			fork: vi.fn(), reload: vi.fn(),
		} satisfies WorkspaceChatActions;
		render(ChatSurface, { ...props(), chatActions });
		await fireEvent.click(screen.getByRole('button', { name: m.sidebar_actions_settings() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.chat_parent_title() }));
		expect(chatActions.requestParent).toHaveBeenCalledWith(sessions.selectedChat);
	});

	it('archives the mobile toolbar chat', async () => {
		sessions.selectedChat = { ...chat(), status: 'running' };
		const chatActions = {
			requestParent: vi.fn(), requestDelete: vi.fn(), requestRename: vi.fn(), requestDetails: vi.fn(),
			requestShare: vi.fn(), requestProjectPath: vi.fn(), toggleArchive: vi.fn(), configurePreambles: vi.fn(),
			fork: vi.fn(), reload: vi.fn(),
		} satisfies WorkspaceChatActions;
		render(ChatSurface, { ...props(), chatActions });
		await fireEvent.click(screen.getByRole('button', { name: m.sidebar_actions_settings() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.sidebar_chats_archive() }));
		expect(chatActions.toggleArchive).toHaveBeenCalledWith(sessions.selectedChat);
	});
	afterEach(() => {
		cleanup();
		sessions.selectedChat = null;
		conversationTestPort.attached = true;
		conversationTestPort.detach = undefined;
		conversationTestPort.freshSessionChatIds.length = 0;
		executors.gitAvailable.mockReturnValue(true);
		vi.clearAllMocks();
	});

	it('runs the conversation commands from the current-chat menu', async () => {
		sessions.selectedChat = { ...chat(), status: 'running', canReloadFromNativeHistory: true };
		const chatActions = {
			requestParent: vi.fn(), requestDelete: vi.fn(), requestRename: vi.fn(), requestDetails: vi.fn(),
			requestShare: vi.fn(), requestProjectPath: vi.fn(), toggleArchive: vi.fn(), configurePreambles: vi.fn(),
			fork: vi.fn(), reload: vi.fn(),
		} satisfies WorkspaceChatActions;
		render(ChatSurface, { ...props(), chatActions });
		const menu = screen.getByRole('button', { name: m.sidebar_actions_settings() });

		await fireEvent.click(menu);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.chat_user_message_navigator_menu() }));
		expect(conversationTestPort.openNavigator).toHaveBeenCalledOnce();

		await fireEvent.click(menu);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.chat_session_fresh() }));
		expect(conversationTestPort.freshSessionChatIds).toEqual(['chat-1']);

		await fireEvent.click(menu);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.sidebar_chats_reload() }));
		expect(chatActions.reload).toHaveBeenCalledExactlyOnceWith(sessions.selectedChat);
	});

	it('offers no conversation commands from the current-chat menu while none are attached', async () => {
		conversationTestPort.attached = false;
		sessions.selectedChat = { ...chat(), status: 'running' };
		render(ChatSurface, props());

		await fireEvent.click(screen.getByRole('button', { name: m.sidebar_actions_settings() }));
		expect(screen.getByRole('menuitem', { name: m.chat_parent_title() })).toBeTruthy();
		expect(screen.queryByRole('menuitem', { name: m.chat_user_message_navigator_menu() })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: m.chat_session_fresh() })).toBeNull();
	});

	it('drops the conversation commands from the current-chat menu once the conversation detaches', async () => {
		sessions.selectedChat = { ...chat(), status: 'running' };
		render(ChatSurface, props());
		const menu = screen.getByRole('button', { name: m.sidebar_actions_settings() });
		const openMenu = async () => {
			await fireEvent.click(menu);
			return screen.findByRole('menuitem', { name: m.chat_parent_title() });
		};

		await openMenu();
		expect(screen.getByRole('menuitem', { name: m.chat_user_message_navigator_menu() })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: m.chat_session_fresh() })).toBeTruthy();
		await fireEvent.keyDown(document, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

		conversationTestPort.detach!();
		await openMenu();
		expect(screen.queryByRole('menuitem', { name: m.chat_user_message_navigator_menu() })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: m.chat_session_fresh() })).toBeNull();
	});

	it('keeps workspace commands available without a selected chat', async () => {
		const rendered = render(ChatSurface, props());
		const conversation = rendered.container.querySelector('[data-conversation-workspace-layer]');
		expect(conversation?.classList.contains('invisible')).toBe(true);
		expect(conversation?.hasAttribute('inert')).toBe(true);
		expect(conversation?.getAttribute('aria-hidden')).toBe('true');
		await fireEvent.click(screen.getByRole('button', { name: m.sidebar_actions_settings() }));
		expect(screen.queryByRole('menuitem', { name: m.share_button() })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: m.sidebar_chats_details() })).toBeNull();
		expect(screen.getByRole('menuitem', { name: m.workspace_open_chat_map() })).toBeTruthy();
		expect(screen.getByRole('menuitem', { name: m.workspace_open_pull_requests() })).toBeTruthy();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.workspace_open_chat_canvas() }));
		expect(workspace.focusMobileSingleton).toHaveBeenCalledWith('chat-canvas');
	});

	it('keeps chat actions out of the empty toolbar while global selection catches up', async () => {
		sessions.selectedChat = chat();
		const rendered = render(ChatSurface, props(true, false));
		const conversation = screen.getByTestId('conversation-workspace-stub');

		await fireEvent.click(screen.getByRole('button', { name: m.sidebar_actions_settings() }));
		expect(screen.queryByRole('menuitem', { name: m.share_button() })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: m.sidebar_chats_details() })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: m.sidebar_tooltips_delete_chat() })).toBeNull();
		expect(screen.getByRole('menuitem', { name: m.workspace_open_chat_map() })).toBeTruthy();

		await rendered.rerender(props());
		expect(screen.getByRole('menuitem', { name: m.share_button() })).toBeTruthy();
		expect(screen.getByTestId('conversation-workspace-stub')).toBe(conversation);
	});

	it.each([true, false])(
		'opens global views from the menu with current-chat Git available=%s',
		async (available) => {
			sessions.selectedChat = chat();
			executors.gitAvailable.mockReturnValue(available);
			render(ChatSurface, props());
			for (const [kind, label] of [
				['chat-map', m.workspace_open_chat_map()],
				['chat-canvas', m.workspace_open_chat_canvas()],
				['pull-requests', m.workspace_open_pull_requests()],
			] as const) {
				await fireEvent.click(screen.getByRole('button', { name: m.sidebar_actions_settings() }));
				await fireEvent.click(screen.getByRole('menuitem', { name: label }));
				expect(workspace.focusMobileSingleton).toHaveBeenLastCalledWith(kind);
			}
		},
	);

	it('keeps the current-chat menu end-aligned only on mobile', async () => {
		sessions.selectedChat = chat();
		const rendered = render(ChatSurface, props());
		const toolbar = rendered.container.querySelector('[data-mobile-chat-toolbar]');
		const menu = screen.getByRole('button', { name: m.sidebar_actions_settings() });
		const menuRegion = rendered.container.querySelector('[data-mobile-current-chat-menu]');

		expect(toolbar).toBeTruthy();
		expect(toolbar?.classList.contains('sm:hidden')).toBe(false);
		expect(toolbar?.classList.contains('justify-end')).toBe(true);
		expect(toolbar?.children).toHaveLength(1);
		expect(toolbar?.firstElementChild).toBe(menuRegion);
		expect(menuRegion?.contains(menu)).toBe(true);
		expect(
			screen.getByTestId('conversation-workspace-stub').getAttribute('data-reserve-mobile-toolbar'),
		).toBe('true');

		await rendered.rerender(props(false));
		expect(rendered.container.querySelector('[data-mobile-chat-toolbar]')).toBeNull();
	});

	it('prepares row-owned transient UI before hiding the conversation layer', async () => {
		sessions.selectedChat = chat();
		const rendered = render(ChatSurface, props());
		const workspace = screen.getByTestId('conversation-workspace-stub');

		expect(workspace.getAttribute('data-prepare-hide-count')).toBe('0');
		await rendered.rerender(props(true, false));
		expect(workspace.getAttribute('data-prepare-hide-count')).toBe('1');
		expect(screen.getByTestId('conversation-workspace-stub')).toBe(workspace);
		const conversation = rendered.container.querySelector('[data-conversation-workspace-layer]');
		expect(conversation?.classList.contains('invisible')).toBe(true);
		expect(conversation?.hasAttribute('inert')).toBe(true);
		expect(conversation?.getAttribute('aria-hidden')).toBe('true');
	});

	it('keeps row-owned transient UI visible while a modal makes the chat inert', async () => {
		sessions.selectedChat = chat();
		const rendered = render(ChatSurface, props());
		const workspace = screen.getByTestId('conversation-workspace-stub');

		await rendered.rerender(props(true, true, false));

		expect(workspace.getAttribute('data-visible')).toBe('true');
		expect(workspace.getAttribute('data-prepare-hide-count')).toBe('0');
	});
});
