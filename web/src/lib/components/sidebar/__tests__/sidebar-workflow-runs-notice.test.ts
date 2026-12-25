import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ChatListEntry, ChatListResponse } from '$shared/chat-list';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import type { ChatSessionsStoreDeps } from '$lib/chat/sessions/chat-sessions-contract.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';
import { createSidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import SidebarHost from './SidebarHost.svelte';

const NOTICE = 'Workflow runs are unavailable. A server restart may help. Chats still work.';
const CHAT_TITLE = 'Synthetic chat';
const EMPTY_RESULTS = 'No matching chats or workflow runs';

function entry(): ChatListEntry {
	return {
		id: 'chat-1',
		parentChatId: null,
		lineage: null,
		agentId: 'claude',
		agentOwnershipEpoch: 'epoch-1',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		title: CHAT_TITLE,
		projectPath: '/workspace/app',
		orderGroup: 'normal',
		tags: [],
		activity: { createdAt: null, lastActivityAt: null, lastReadAt: null },
		preview: { lastMessage: '' },
		isPinned: false,
		isArchived: false,
		isActive: false,
		isProcessing: false,
		processingPhase: null,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		isUnread: false,
	};
}

function listed(runsAvailable: boolean): ChatListResponse {
	return chatListResponse({
		sessions: [entry()],
		workflowRuns: runsAvailable ? [workflowSidebarRun('run-1')] : [],
		workflowRunsAvailable: runsAvailable,
	});
}

const withRuns = listed(true);
const withoutRuns = listed(false);
const emptyWithoutRuns = chatListResponse({ sessions: [], workflowRunsAvailable: false });

function sessionsWith(...responses: ChatListResponse[]) {
	const listChats = vi.fn<NonNullable<ChatSessionsStoreDeps['listChats']>>();
	for (const response of responses) listChats.mockResolvedValueOnce(response);
	return new ChatSessionsStore({ listChats });
}

function notice(scope: ParentNode = document): HTMLElement | null {
	return scope.querySelector<HTMLElement>('[data-slot="sidebar-workflow-runs-notice"]');
}

function chatRow(): HTMLElement {
	return document.querySelector('[data-sidebar-virtual-row="chat-1"]') as HTMLElement;
}

function controlsFor(chatSessions: ChatSessionsStore): SidebarWorkflowControls {
	return {
		get runs() {
			return chatSessions.workflowRuns;
		},
		get runsAvailable() {
			return chatSessions.workflowRunsAvailable;
		},
		toggle() {},
		openRun() {},
		openChat() {},
		chatTitle: () => '',
		refresh() {},
	};
}

function searchStore(getChats: () => ChatSessionRecord[]) {
	return createSidebarSearchStore({
		getChats,
		getSelectedChatId: () => null,
		getTranscriptSearchEnabled: () => false,
		getSearchResultSort: () => 'relevance',
		notifyError: vi.fn(),
	});
}

async function renderSidebar(chatSessions: ChatSessionsStore, props: Record<string, unknown> = {}) {
	render(SidebarHost, {
		chatSessions,
		workflowControls: controlsFor(chatSessions),
		autoLoadSavedSearches: false,
		...props,
	});
	await chatSessions.refreshChats();
}

async function openSearch(): Promise<HTMLElement> {
	await fireEvent.click(screen.getByRole('button', { name: 'Search chats...' }));
	return (await screen.findByRole('dialog', { name: 'Search chats...' })) as HTMLElement;
}

describe('sidebar notice for unavailable workflow runs', () => {
	afterEach(cleanup);

	it('shows the notice beside usable chats and removes it when runs return', async () => {
		const chatSessions = sessionsWith(withRuns, withoutRuns, withRuns);
		const onChatSelect = vi.fn();
		await renderSidebar(chatSessions, { onChatSelect });
		await screen.findByText(CHAT_TITLE);
		expect(notice()).toBeNull();

		await chatSessions.quietRefreshChats();
		await waitFor(() => expect(notice()?.textContent).toContain(NOTICE));
		expect(notice()?.getAttribute('role')).toBe('status');
		await fireEvent.click(within(chatRow()).getByText(CHAT_TITLE));
		expect(onChatSelect).toHaveBeenCalledWith('chat-1');

		await chatSessions.quietRefreshChats();
		await waitFor(() => expect(notice()).toBeNull());
		expect(screen.getByText(CHAT_TITLE)).toBeTruthy();
	});

	it('keeps the notice with an empty roster', async () => {
		await renderSidebar(sessionsWith(emptyWithoutRuns));
		await waitFor(() => expect(notice()?.textContent).toContain(NOTICE));
		expect(screen.getByText('No chats yet')).toBeTruthy();
	});

	it('keeps the notice when a filter hides every row', async () => {
		const chatSessions = sessionsWith(withoutRuns);
		const sidebarSearch = searchStore(() => chatSessions.orderedChats);
		sidebarSearch.applyQuery('zzz-no-match');
		await renderSidebar(chatSessions, { sidebarSearch });
		await waitFor(() => expect(notice()?.textContent).toContain(NOTICE));
		expect(screen.getByText(EMPTY_RESULTS)).toBeTruthy();
		expect(document.querySelector('[data-sidebar-virtual-row="chat-1"]')).toBeNull();
	});

	it('shows the notice in the search dialog with results and with an empty state until runs return', async () => {
		const chatSessions = sessionsWith(withoutRuns, withRuns);
		await renderSidebar(chatSessions, {
			sidebarSearch: searchStore(() => chatSessions.orderedChats),
		});
		await screen.findByText(CHAT_TITLE);
		const dialog = await openSearch();
		expect(notice(dialog)?.textContent).toContain(NOTICE);
		expect(within(dialog).getByText(CHAT_TITLE)).toBeTruthy();

		const input = within(dialog).getByRole('textbox');
		await fireEvent.input(input, { target: { value: 'zzz-no-match' } });
		await waitFor(() => expect(within(dialog).getByText(EMPTY_RESULTS)).toBeTruthy());
		expect(notice(dialog)?.textContent).toContain(NOTICE);

		await chatSessions.quietRefreshChats();
		await waitFor(() => expect(notice(dialog)).toBeNull());
	});

	it('keeps the notice in the search dialog when nothing is listed', async () => {
		await renderSidebar(sessionsWith(emptyWithoutRuns));
		const dialog = await openSearch();
		expect(notice(dialog)?.textContent).toContain(NOTICE);
		expect(within(dialog).getByText(EMPTY_RESULTS)).toBeTruthy();
	});
});
