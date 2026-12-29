import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';

import SavedSearchEditorDialog from '../SavedSearchEditorDialog.svelte';
import SavedSearchManagerDialog from '../SavedSearchManagerDialog.svelte';
import SidebarControlsRow from '../../SidebarControlsRow.svelte';
import SidebarSearchDialog from '../SidebarSearchDialog.svelte';
import SidebarSearchDock from '../SidebarSearchDock.svelte';
import SidebarSearchContext from '../SidebarSearchContext.svelte';
import SidebarSearchDialogHost from './SidebarSearchDialogHost.svelte';
import SidebarHost from '../../__tests__/SidebarHost.svelte';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { createSidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
import { SEARCH_RESULT_ROW_HEIGHT } from '../sidebar-search-results';

import type { ComponentProps } from 'svelte';
import type { SavedChatSearch } from '$lib/api/settings';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

function createChat(
	id: string,
	title: string,
	overrides: Partial<ChatSessionRecord> = {},
): ChatSessionRecord {
	return {
		id,
		parentChatId: null,
		lineage: null,
		projectPath: '/tmp/project',
		orderGroup: 'normal',
		title,
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'low',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: '2025-01-01T00:00:00.000Z',
		lastActivityAt: '2025-01-01T00:00:00.000Z',
		lastReadAt: '2025-01-01T00:00:00.000Z',
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'draft',
		agentOwnershipEpoch: null,
		lastMessage: `${title} preview`,
		tags: [],
		firstMessage: `${title} first`,
		...overrides,
	};
}

function createRun(
	id: string,
	name: string,
	overrides: Partial<WorkflowSidebarRun> = {},
): WorkflowSidebarRun {
	return {
		runId: id,
		name,
		status: 'failed',
		origin: { kind: 'manual' },
		definitionId: 'definition-1',
		updatedAt: '2025-01-01T02:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 1, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/tmp/project',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

function createSavedSearch(id: string, title: string, query: string): SavedChatSearch {
	return {
		id,
		title,
		query,
		showAsSidebarPill: true,
		showInSidebarMenu: true,
		showInSearchDialog: true,
		createdAt: '2025-01-01T00:00:00.000Z',
		updatedAt: '2025-01-01T00:00:00.000Z',
	};
}

async function openControlsMenu(
	overrides: Partial<ComponentProps<typeof SidebarControlsRow>> = {},
) {
	render(SidebarControlsRow, {
		isLoading: false,
		onOpenSearchDialog: vi.fn(),
		onCreateChat: vi.fn(),
		onShowScheduledPrompts: vi.fn(),
		onShowPreambles: vi.fn(),
		onShowSnippets: vi.fn(),
		onShowWorkflows: vi.fn(),
		onShowUsage: vi.fn(),
		onShowSettings: vi.fn(),
		...overrides,
	});
	const trigger = screen.getByRole('button', { name: 'More actions' });
	await fireEvent.click(trigger);
	await screen.findByRole('menu');
	return trigger;
}

describe('sidebar search interactions', () => {
	afterEach(() => {
		cleanup();
	});

	it('omits the separate New Window control from the sidebar toolbar', () => {
		const { container } = render(SidebarControlsRow, {
			isLoading: false,
			onOpenSearchDialog: vi.fn(),
			onCreateChat: vi.fn(),
			onShowScheduledPrompts: vi.fn(),
			onShowPreambles: vi.fn(),
			onShowSnippets: vi.fn(),
			onShowWorkflows: vi.fn(),
			onShowUsage: vi.fn(),
			onShowSettings: vi.fn(),
		});

		expect(container.querySelector('[data-workspace-new-window-menu]')).toBeNull();
	});

	it('renders as one body-level application dialog', async () => {
		render(SidebarSearchDialog, {
			open: true,
			query: '',
			filteredChats: [createChat('chat-1', 'First chat')],
			savedSearches: [],
			currentTime: new Date('2025-01-01T03:00:00.000Z'),
			highlightedIndex: 0,
			onQueryChange: vi.fn(),
			onSelectChat: vi.fn(),
			onApplySavedSearch: vi.fn(),
			onCreateSavedSearch: vi.fn(),
			onOpenManager: vi.fn(),
			onHighlightChange: vi.fn(),
			onClose: vi.fn(),
		});

		const dialog = await screen.findByRole('dialog', { name: 'Search chats...' });
		expect(dialog.parentElement).toBe(document.body);
		expect(document.querySelectorAll('[data-slot="dialog-overlay"]')).toHaveLength(1);
	});

	it('renders icon-only mobile actions with full touch targets', () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
		});

		const inputShell = document.querySelector('[data-slot="search-dialog-input-shell"]');
		expect(inputShell?.className).toContain('h-11');
		expect(inputShell?.className).toContain('min-[769px]:pointer-fine:h-9');

		for (const name of ['Search help', 'Add saved search', 'Manage searches', 'Close search']) {
			const button = screen.getByRole('button', { name });
			expect(button.textContent?.trim()).toBe('');
			expect(button.className).toContain('h-11');
			expect(button.className).toContain('w-11');
		}
	});

	it('opens the first mixed result with Enter and follows arrow selection without an Apply row', async () => {
		const onSelectChat = vi.fn();
		const onSelectRun = vi.fn();
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			workflowRuns: [createRun('run-1', 'Release check')],
			sidebarOrder: ['run-1', 'chat-1'],
			onSelectChat,
			onSelectRun,
		});

		const input = await screen.findByRole('textbox');
		input.focus();
		expect(document.querySelector('[data-sidebar-apply-filter]')).toBeNull();
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectRun).toHaveBeenCalledExactlyOnceWith('run-1');
		expect(onSelectChat).not.toHaveBeenCalled();

		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectChat).toHaveBeenCalledExactlyOnceWith('chat-1');
	});

	it('leaves Enter and arrow keys to an active input method', async () => {
		const onSelectChat = vi.fn();
		const onSelectRun = vi.fn();
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat'), createChat('chat-2', 'Second chat')],
			workflowRuns: [createRun('run-1', 'Release check')],
			sidebarOrder: ['run-1', 'chat-1', 'chat-2'],
			onSelectChat,
			onSelectRun,
		});

		const input = await screen.findByRole('textbox');
		input.focus();
		await fireEvent.keyDown(input, { key: 'ArrowDown', isComposing: true });
		await fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
		await fireEvent.keyDown(input, { key: 'Enter', keyCode: 229 });
		expect(onSelectRun).not.toHaveBeenCalled();
		expect(onSelectChat).not.toHaveBeenCalled();
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectRun).toHaveBeenCalledExactlyOnceWith('run-1');
	});

	it('activates a workflow run option by touch and click while preserving chat selection', async () => {
		const onSelectChat = vi.fn();
		const onSelectRun = vi.fn();
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat'), createChat('chat-2', 'Second chat')],
			workflowRuns: [createRun('run-1', 'Release check'), createRun('run-2', 'Deploy gate')],
			sidebarOrder: ['run-2', 'chat-1', 'run-1', 'chat-2'],
			onSelectChat,
			onSelectRun,
		});

		const options = await screen.findAllByRole('option');
		expect(options.map((option) => option.getAttribute('data-search-result-kind'))).toEqual([
			'workflow-run',
			'chat',
			'workflow-run',
			'chat',
		]);
		const run = screen.getByRole('option', { name: /Release check/ });
		expect(run.getAttribute('data-sidebar-workflow-run')).toBe('run-1');
		await fireEvent.touchStart(run);
		await fireEvent.touchEnd(run);
		await fireEvent.click(run);
		expect(onSelectRun).toHaveBeenCalledExactlyOnceWith('run-1');

		await fireEvent.click(screen.getByRole('option', { name: /First chat/ }));
		expect(onSelectChat).toHaveBeenCalledExactlyOnceWith('chat-1');
	});

	it('does nothing when Enter has no result and offers no Apply action', async () => {
		const onSelectChat = vi.fn();
		render(SidebarSearchDialog, {
			open: true,
			query: 'workflow:"Missing run" is:archived',
			filteredChats: [],
			workflowRuns: [],
			sidebarOrder: [],
			savedSearches: [],
			currentTime: new Date(),
			highlightedIndex: 0,
			onQueryChange: vi.fn(),
			onSelectChat,
			onSelectRun: vi.fn(),
			onApplySavedSearch: vi.fn(),
			onCreateSavedSearch: vi.fn(),
			onOpenManager: vi.fn(),
			onHighlightChange: vi.fn(),
			onClose: vi.fn(),
		});
		const input = await screen.findByRole('textbox');
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectChat).not.toHaveBeenCalled();
		expect(document.querySelector('[data-sidebar-apply-filter]')).toBeNull();
	});
	it('does not select a replacement for a missing highlight and restores keyboard navigation', async () => {
		const onSelectChat = vi.fn();
		const onHighlightChange = vi.fn();
		render(SidebarSearchDialog, {
			open: true,
			query: '',
			filteredChats: [createChat('chat-1', 'First chat')],
			savedSearches: [],
			currentTime: new Date(),
			highlightedIndex: -1,
			onQueryChange: vi.fn(),
			onSelectChat,
			onApplySavedSearch: vi.fn(),
			onCreateSavedSearch: vi.fn(),
			onOpenManager: vi.fn(),
			onHighlightChange,
			onClose: vi.fn(),
		});
		const input = await screen.findByRole('textbox');
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectChat).not.toHaveBeenCalled();
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		expect(onHighlightChange).toHaveBeenCalledExactlyOnceWith(0);
	});

	it('does not redirect Enter after reapplying a saved search and removing its first match', async () => {
		const first = createChat('first', 'Needle first');
		const second = createChat('second', 'Needle second');
		const chatSessions = new ChatSessionsStore();
		chatSessions.byId = { first, second };
		chatSessions.order = ['first', 'second'];
		const sidebarSearch = createSidebarSearchStore({
			getChats: () => chatSessions.orderedChats,
			getSelectedChatId: () => null,
			getTranscriptSearchEnabled: () => false,
			getSearchResultSort: () => 'relevance',
			notifyError: vi.fn(),
		});
		sidebarSearch.setSavedSearches([createSavedSearch('needle', 'Needle', 'needle')]);
		const onChatSelect = vi.fn();
		render(SidebarHost, {
			chatSessions,
			sidebarSearch,
			onChatSelect,
			autoLoadSavedSearches: false,
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Search chats...' }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(await within(dialog).findByRole('button', { name: 'Needle' }));
		await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(2));
		expect(screen.getAllByRole('option')[0]?.getAttribute('aria-selected')).toBe('true');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Needle' }));

		chatSessions.byId = { second };
		chatSessions.order = ['second'];
		await waitFor(() => expect(screen.getAllByRole('option')).toHaveLength(1));
		await fireEvent.keyDown(screen.getByRole('textbox'), { key: 'Enter' });
		expect(onChatSelect).not.toHaveBeenCalled();
	});

	it('opens the highlighted chat from the query input and respects arrow selection', async () => {
		const onSelectChat = vi.fn();

		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat'), createChat('chat-2', 'Second chat')],
			onSelectChat,
		});

		const input = await screen.findByRole('textbox');
		input.focus();

		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectChat).toHaveBeenNthCalledWith(1, 'chat-1');

		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectChat).toHaveBeenNthCalledWith(2, 'chat-2');
	});

	it('prefetches once keyboard navigation reaches the final eight loaded rows', async () => {
		const onLoadMoreTranscriptResults = vi.fn(async () => undefined);
		render(SidebarSearchDialogHost, {
			filteredChats: Array.from({ length: 10 }, (_, index) =>
				createChat(`chat-${index}`, `Chat ${index}`),
			),
			hasMoreTranscriptResults: true,
			onLoadMoreTranscriptResults,
		});

		const input = await screen.findByRole('textbox');
		input.focus();
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		expect(onLoadMoreTranscriptResults).not.toHaveBeenCalled();
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		expect(onLoadMoreTranscriptResults).toHaveBeenCalledTimes(1);
	});

	it.each([
		['page', { transcriptSearchPageError: 'Loading more results failed.' }],
		['revalidation', { transcriptSearchRevalidationError: 'Updating results failed.' }],
	])(
		'does not prefetch from the keyboard while a %s error requires explicit retry',
		async (_errorKind, errorProps) => {
			const onLoadMoreTranscriptResults = vi.fn(async () => undefined);
			render(SidebarSearchDialogHost, {
				filteredChats: Array.from({ length: 10 }, (_, index) =>
					createChat(`chat-${index}`, `Chat ${index}`),
				),
				hasMoreTranscriptResults: true,
				onLoadMoreTranscriptResults,
				...errorProps,
			});

			const input = await screen.findByRole('textbox');
			input.focus();
			await fireEvent.keyDown(input, { key: 'ArrowDown' });
			await fireEvent.keyDown(input, { key: 'ArrowDown' });

			expect(onLoadMoreTranscriptResults).not.toHaveBeenCalled();
		},
	);

	it('changes the search-result sort from the keyboard-reachable menu', async () => {
		const onSortChange = vi.fn();
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			onSortChange,
		});

		const trigger = await screen.findByRole('button', {
			name: 'Sort search results: Best match',
		});
		trigger.focus();
		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByRole('menuitemradio', { name: 'Creation time' }));

		expect(onSortChange).toHaveBeenCalledWith('created');
		expect(screen.getByRole('button', { name: 'Sort search results: Creation time' })).toBeTruthy();
	});

	it('reorders mixed chat and run rows when the selected sort changes', async () => {
		const props = {
			filteredChats: [
				createChat('chat-new', 'New chat', { lastActivityAt: '2025-03-01T00:00:00.000Z' }),
				createChat('chat-old', 'Old chat', {
					createdAt: '2024-12-01T00:00:00.000Z',
					lastActivityAt: '2024-12-01T00:00:00.000Z',
				}),
			],
			workflowRuns: [
				createRun('run-old', 'Old run', { updatedAt: '2025-01-01T00:00:00.000Z' }),
				createRun('run-new', 'New run', { updatedAt: '2025-04-01T00:00:00.000Z' }),
			],
			sidebarOrder: ['run-old', 'chat-new', 'chat-old', 'run-new'],
			sort: 'relevance' as const,
		};
		const view = render(SidebarSearchDialogHost, props);
		const rowText = () => screen.getAllByRole('option').map((row) => row.textContent);
		expect(rowText()[0]).toContain('Old run');

		await view.rerender({ ...props, sort: 'activity' });

		expect(rowText().map((text) => text?.replace(/\s+/g, ' ').trim())).toEqual([
			expect.stringContaining('New run'),
			expect.stringContaining('New chat'),
			expect.stringContaining('Old run'),
			expect.stringContaining('Old chat'),
		]);
	});

	it('closes the sort menu before Escape closes the search dialog', async () => {
		const onClose = vi.fn();
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			onSortChange: vi.fn(),
			onClose,
		});

		await fireEvent.click(
			await screen.findByRole('button', { name: 'Sort search results: Best match' }),
		);
		const item = await screen.findByRole('menuitemradio', { name: 'Recent activity' });
		await fireEvent.keyDown(item, { key: 'Escape', bubbles: true });
		expect(onClose).not.toHaveBeenCalled();
		await waitFor(() => expect(screen.queryByRole('menuitemradio')).toBeNull());

		const input = screen.getByRole('textbox');
		await fireEvent.keyDown(input, { key: 'Escape', bubbles: true });
		expect(onClose).toHaveBeenCalledTimes(1);
	});

	it('does not publish an invalid highlight for empty results', async () => {
		const onHighlightChange = vi.fn();
		render(SidebarSearchDialog, {
			open: true,
			query: '',
			filteredChats: [],
			savedSearches: [],
			currentTime: new Date('2025-01-01T03:00:00.000Z'),
			highlightedIndex: 0,
			onQueryChange: vi.fn(),
			onSelectChat: vi.fn(),
			onApplySavedSearch: vi.fn(),
			onCreateSavedSearch: vi.fn(),
			onOpenManager: vi.fn(),
			onHighlightChange,
			onClose: vi.fn(),
		});

		const input = await screen.findByRole('textbox');
		await fireEvent.keyDown(input, { key: 'ArrowDown' });
		await fireEvent.keyDown(input, { key: 'j', ctrlKey: true });

		expect(onHighlightChange).not.toHaveBeenCalled();
	});

	it('keeps Tab focus inside the search dialog', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [],
		});

		const dialog = await screen.findByRole('dialog');
		const input = screen.getByRole('textbox');
		const focusable = Array.from(
			dialog.querySelectorAll<HTMLElement>(
				'button:not(:disabled), input:not(:disabled), [tabindex]:not([tabindex="-1"])',
			),
		);
		const lastVisible = focusable.at(-1);
		expect(lastVisible).toBeTruthy();
		lastVisible!.focus();

		await fireEvent.keyDown(lastVisible!, { key: 'Tab', bubbles: true });
		expect(document.activeElement).toBe(input);

		await fireEvent.keyDown(input, { key: 'Tab', shiftKey: true, bubbles: true });
		expect(document.activeElement).toBe(lastVisible);
	});

	it('opens a deep virtualized highlighted chat from the query input', async () => {
		const onSelectChat = vi.fn();

		render(SidebarSearchDialog, {
			open: true,
			query: '',
			filteredChats: Array.from({ length: 120 }, (_, index) =>
				createChat(`chat-${index}`, `Chat ${index}`),
			),
			savedSearches: [],
			currentTime: new Date('2025-01-01T03:00:00.000Z'),
			highlightedIndex: 90,
			onQueryChange: vi.fn(),
			onSelectChat,
			onApplySavedSearch: vi.fn(),
			onCreateSavedSearch: vi.fn(),
			onOpenManager: vi.fn(),
			onHighlightChange: vi.fn(),
			onClose: vi.fn(),
		});

		const input = await screen.findByRole('textbox');
		input.focus();

		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(onSelectChat).toHaveBeenCalledWith('chat-90');
	});

	it('keeps the transcript status in fixed dialog chrome outside the scrolling results', () => {
		render(SidebarSearchDialog, {
			open: true,
			query: '',
			filteredChats: [createChat('chat-1', 'First chat')],
			savedSearches: [],
			transcriptSearchEnabled: true,
			currentTime: new Date('2025-01-01T03:00:00.000Z'),
			highlightedIndex: 0,
			onQueryChange: vi.fn(),
			onSelectChat: vi.fn(),
			onApplySavedSearch: vi.fn(),
			onCreateSavedSearch: vi.fn(),
			onOpenManager: vi.fn(),
			onHighlightChange: vi.fn(),
			onClose: vi.fn(),
		});

		const statusRow = document.querySelector('[data-slot="transcript-search-status"]');
		if (!(statusRow instanceof HTMLElement)) throw new Error('Expected transcript search status');
		const results = document.querySelector('[data-slot="search-dialog-results"]');
		expect(results).toBeInstanceOf(HTMLElement);
		expect(statusRow.parentElement).toBe(results?.parentElement);
		expect(statusRow.nextElementSibling).toBe(results);
		expect(statusRow.classList.contains('h-8')).toBe(true);
	});

	it('does not scroll a partially visible result into view on pointer hover', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: Array.from({ length: 120 }, (_, index) =>
				createChat(`chat-${index}`, `Chat ${index}`),
			),
		});

		const viewport = document.querySelector('[data-slot="search-dialog-results"]');
		if (!(viewport instanceof HTMLElement)) {
			throw new Error('Expected search dialog results viewport');
		}
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		const initialScrollTop = SEARCH_RESULT_ROW_HEIGHT * 50 + 10;
		viewport.scrollTop = initialScrollTop;
		await fireEvent.scroll(viewport);
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		expect(viewport.scrollTop).toBe(initialScrollTop);
		const title = await screen.findByText('Chat 50');
		const row = title.closest('[role="option"]');
		if (!(row instanceof HTMLElement)) throw new Error('Expected search result row');

		await fireEvent.mouseEnter(row);
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));

		expect(viewport.scrollTop).toBe(initialScrollTop);
	});

	it('does not let Enter on the manage button, add button, or saved-search pills open a chat', async () => {
		const onSelectChat = vi.fn();
		const onOpenManager = vi.fn();
		const onCreateSavedSearch = vi.fn();
		const onApplySavedSearch = vi.fn();

		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			savedSearches: [createSavedSearch('search-1', 'Unread', 'status:unread')],
			onSelectChat,
			onOpenManager,
			onCreateSavedSearch,
			onApplySavedSearch,
		});

		const input = await screen.findByRole('textbox');
		await fireEvent.input(input, { target: { value: 'tag:ops' } });

		const addButton = screen.getByRole('button', { name: 'Add saved search' });
		addButton.focus();
		await fireEvent.keyDown(addButton, { key: 'Enter' });

		const manageButton = screen.getByRole('button', { name: 'Manage searches' });
		manageButton.focus();
		await fireEvent.keyDown(manageButton, { key: 'Enter' });

		const pillButton = screen.getByRole('button', { name: 'Unread' });
		pillButton.focus();
		await fireEvent.keyDown(pillButton, { key: 'Enter' });

		expect(onSelectChat).not.toHaveBeenCalled();
		expect(onOpenManager).not.toHaveBeenCalled();
		expect(onCreateSavedSearch).not.toHaveBeenCalled();
		expect(onApplySavedSearch).not.toHaveBeenCalled();
	});

	it('closes from the header close button beside the query input', async () => {
		const onClose = vi.fn();

		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			onClose,
		});

		await screen.findByRole('textbox');
		const inputShell = document.querySelector('[data-slot="search-dialog-input-shell"]');
		const closeButton = screen.getByRole('button', { name: 'Close search' });

		expect(inputShell?.nextElementSibling).toBe(closeButton);
		expect(closeButton.className).toContain('h-11');
		expect(closeButton.className).toContain('w-11');
		expect(closeButton.className).toContain('min-[769px]:pointer-fine:h-9');

		await fireEvent.click(closeButton);

		expect(onClose).toHaveBeenCalledTimes(1);
		await waitFor(() => {
			expect(screen.queryByRole('textbox')).toBeNull();
		});
	});

	it('closes from Ctrl-S inside the dialog', async () => {
		const onClose = vi.fn();

		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			onClose,
		});

		const input = await screen.findByRole('textbox');
		input.focus();
		await fireEvent.keyDown(input, { key: 's', ctrlKey: true, bubbles: true });

		expect(onClose).toHaveBeenCalledTimes(1);
		await waitFor(() => {
			expect(screen.queryByRole('textbox')).toBeNull();
		});
	});

	it('uses a command-palette shell with a fixed scrollable results pane', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat'), createChat('chat-2', 'Second chat')],
		});

		const dialogContent = document.querySelector('[data-search-dialog-content]');
		expect(dialogContent?.className).toContain('top-[var(--app-sheet-center-y,50%)]');
		expect(dialogContent?.className).toContain('h-[var(--app-sheet-height,100dvh)]');
		expect(dialogContent?.className).toContain('w-[var(--app-width,100%)]');
		expect(dialogContent?.className).toContain('min-[769px]:pointer-fine:max-w-3xl');
		expect(dialogContent?.className).toContain('min-[769px]:pointer-fine:rounded-2xl');

		const inputShell = document.querySelector('[data-slot="search-dialog-input-shell"]');
		expect(inputShell?.className).toContain('relative');
		expect(inputShell?.className).toContain('rounded-lg');
		expect(inputShell?.className).toContain('border');
		expect(inputShell?.className).toContain('bg-muted/50');

		const input = await screen.findByRole('textbox');
		expect(input.className).toContain('bg-transparent');
		expect(input.className).toContain('pl-9');
		expect(input.className).toContain('pr-11');
		expect(input.className).toContain('text-base');
		expect(input.className).toContain('min-[769px]:pointer-fine:text-sm');
		expect(input.className).toContain('outline-none');

		expect(await screen.findByRole('listbox')).toBeTruthy();
		expect(document.querySelector('[data-slot="search-dialog-results"]')?.className).toContain(
			'flex-1',
		);
		expect(document.querySelector('[data-slot="search-dialog-results"]')?.className).toContain(
			'overflow-y-auto',
		);
		expect(document.querySelector('[data-slot="search-dialog-results"]')?.className).toContain(
			'touch-pan-y',
		);
	});

	it('disables save for an empty query, enables it for a non-empty query, and opens the add dialog callback', async () => {
		const onCreateSavedSearch = vi.fn();

		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			onCreateSavedSearch,
		});

		const saveButton = await screen.findByRole('button', { name: 'Add saved search' });
		expect((saveButton as HTMLButtonElement).disabled).toBe(true);

		const input = screen.getByRole('textbox');
		await fireEvent.input(input, { target: { value: 'tag:ops' } });

		expect(
			(screen.getByRole('button', { name: 'Add saved search' }) as HTMLButtonElement).disabled,
		).toBe(false);

		await fireEvent.click(screen.getByRole('button', { name: 'Add saved search' }));
		expect(onCreateSavedSearch).toHaveBeenCalledTimes(1);
	});

	it('clears the query from the inline input control without closing the dialog', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
		});

		const input = await screen.findByRole('textbox');
		await fireEvent.input(input, { target: { value: 'tag:ops' } });

		const clearButton = screen.getByRole('button', { name: 'Clear search' });
		expect(
			document.querySelector('[data-slot="search-dialog-input-shell"]')?.contains(clearButton),
		).toBe(true);
		await fireEvent.click(clearButton);

		expect((screen.getByRole('textbox') as HTMLInputElement).value).toBe('');
		expect(screen.queryByRole('button', { name: 'Clear search' })).toBeNull();
		expect(screen.getByRole('dialog')).toBeTruthy();
	});

	it('documents chat order group filters and their negated form', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
		});

		await fireEvent.click(await screen.findByRole('button', { name: 'Search help' }));

		expect(screen.getByText('is:X')).toBeTruthy();
		expect(screen.getByText(/is:!pinned/)).toBeTruthy();
	});

	it('omits the saved-search pill container when there are no saved searches', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [createChat('chat-1', 'First chat')],
			savedSearches: [],
		});

		await screen.findByRole('textbox');
		expect(screen.queryByText('Saved searches')).toBeNull();
		expect(document.querySelector('[data-slot="saved-search-pills"]')).toBeNull();
	});

	it('keeps chat rows shrinkable within the dialog width', async () => {
		render(SidebarSearchDialogHost, {
			filteredChats: [
				createChat(
					'chat-1',
					'Extremely long chat title that should truncate instead of pushing the row past the modal width',
				),
			],
		});

		const option = await screen.findByRole('option');
		expect(option.className).toContain('min-w-0');
		expect(option.className).toContain('bg-accent');
		expect(option.className).toContain('px-3');
		expect(option.className).not.toContain('bg-sidebar-chat-item-bg');

		const summary = option.querySelector('[data-slot="sidebar-chat-summary"]');
		if (!summary) throw new Error('Expected shared summary element');
		expect(summary.className).toContain('min-w-0');

		const title = screen.getByText(
			'Extremely long chat title that should truncate instead of pushing the row past the modal width',
		);
		expect(title.className).toContain('truncate');

		const preview = screen.getByText(
			'Extremely long chat title that should truncate instead of pushing the row past the modal width preview',
		);
		expect(preview.className).toContain('truncate');
	});

	it('renders sidebar menu searches ahead of the row actions and inserts a separator', async () => {
		const onShowScheduledPrompts = vi.fn();
		const onShowSnippets = vi.fn();
		const onShowUsage = vi.fn();
		const trigger = await openControlsMenu({
			sidebarMenuSearches: [
				createSavedSearch('search-1', 'Unread', 'status:unread'),
				createSavedSearch('search-2', 'Active', 'status:active'),
			],
			onApplySidebarMenuSearch: vi.fn(),
			onShowScheduledPrompts,
			onShowSnippets,
			onShowUsage,
		});

		const items = Array.from(
			document.querySelectorAll<HTMLElement>(
				'[role="menuitem"], [role="menuitemcheckbox"], [role="menuitemradio"]',
			),
		);
		const labels = items.map((item) => item.textContent?.trim());
		expect(labels.slice(0, 6)).toEqual([
			'Unread',
			'Active',
			'Tile working chats',
			'Mark all as read',
			'Sort by activity',
			'Configure sidebar',
		]);
		expect(labels.filter((label) => label === 'Configure sidebar')).toHaveLength(1);
		expect(screen.queryByText('Sort order')).toBeNull();
		expect(screen.queryByRole('menuitemradio')).toBeNull();
		expect(
			screen.getByRole('menuitemcheckbox', { name: 'Sort by activity', checked: true }),
		).toBeTruthy();

		await fireEvent.click(screen.getByRole('menuitem', { name: 'Scheduled prompts' }));
		expect(onShowScheduledPrompts).toHaveBeenCalledOnce();

		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Snippets' }));
		expect(onShowSnippets).toHaveBeenCalledOnce();

		await fireEvent.click(trigger);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Usage' }));
		expect(onShowUsage).toHaveBeenCalledOnce();
	});

	it('keeps sorting in the popup and delegates display preferences including nesting', async () => {
		const onShowDisplay = vi.fn();
		await openControlsMenu({ sortMode: 'manual', onApplySortPreset: vi.fn(), onShowDisplay });
		expect(screen.queryByRole('menuitemcheckbox', { name: 'Nest delegated chats' })).toBeNull();
		expect(screen.queryByRole('menuitemcheckbox', { name: 'Show project path' })).toBeNull();
		const reorder = screen.getByRole('menuitem', { name: 'Reorder chats' });
		const sort = screen.getByRole('menuitemcheckbox', { name: 'Sort by activity' });
		const configure = screen.getByRole('menuitem', { name: 'Configure sidebar' });
		expect(reorder.nextElementSibling).toBe(sort);
		expect(sort.nextElementSibling).toBe(configure);
		await fireEvent.click(configure);
		expect(onShowDisplay).toHaveBeenCalledOnce();
	});

	it('enables recent sorting from the unchecked menu item', async () => {
		const onSetSortMode = vi.fn();
		await openControlsMenu({ sortMode: 'manual', onSetSortMode });
		const recentActivitySort = screen.getByRole('menuitemcheckbox', {
			name: 'Sort by activity',
			checked: false,
		});
		await fireEvent.click(recentActivitySort);
		expect(onSetSortMode).toHaveBeenCalledExactlyOnceWith('recent');
	});

	it('leaves sidebar placement preferences to Settings', async () => {
		await openControlsMenu();
		await screen.findByRole('menuitem', { name: 'Settings' });

		expect(screen.getByRole('menuitemcheckbox').textContent?.trim()).toBe('Sort by activity');
	});

	it('suppresses the dock divider when search context sits directly against the controls row', () => {
		render(SidebarControlsRow, {
			isLoading: false,
			visibleUnreadCount: 0,
			hasAdjacentSearchContext: true,
			sidebarMenuSearches: [],
			onOpenSearchDialog: vi.fn(),
			onCreateChat: vi.fn(),
			onApplySidebarMenuSearch: vi.fn(),
			onShowScheduledPrompts: vi.fn(),
			onShowPreambles: vi.fn(),
			onShowSnippets: vi.fn(),
			onShowWorkflows: vi.fn(),
			onShowUsage: vi.fn(),
			onShowSettings: vi.fn(),
		});

		const controlsRow = document.querySelector('[data-slot="sidebar-controls-row"]');
		expect(controlsRow?.className ?? '').not.toMatch(/\bborder-b\b/);
		expect(controlsRow?.className ?? '').toContain('px-2');
	});

	it('omits the saved-search separator when no sidebar menu searches are shown', async () => {
		render(SidebarControlsRow, {
			isLoading: false,
			visibleUnreadCount: 0,
			sidebarMenuSearches: [],
			onOpenSearchDialog: vi.fn(),
			onCreateChat: vi.fn(),
			onApplySidebarMenuSearch: vi.fn(),
			onShowScheduledPrompts: vi.fn(),
			onShowPreambles: vi.fn(),
			onShowSnippets: vi.fn(),
			onShowWorkflows: vi.fn(),
			onShowUsage: vi.fn(),
			onShowSettings: vi.fn(),
		});

		const [mobileTrigger] = screen.getAllByRole('button', { name: 'More actions' });
		await fireEvent.click(mobileTrigger);

		await waitFor(() => {
			expect(screen.getByRole('menu')).toBeTruthy();
		});

		expect(document.querySelectorAll('[data-slot="dropdown-menu-separator"]')).toHaveLength(2);
	});

	it('renders sidebar pill searches and clears a non-matching active search banner', async () => {
		const onOpenSearchDialog = vi.fn();
		const onApplyPillSearch = vi.fn();
		const onClearActiveQuery = vi.fn();

		render(SidebarSearchContext, {
			sidebarPillSearches: [createSavedSearch('search-1', 'Unread', 'status:unread')],
			activeQuery: 'tag:ops',
			onOpenSearchDialog,
			onApplyPillSearch,
			onClearActiveQuery,
		});

		expect(screen.getByRole('button', { name: 'Unread' })).toBeTruthy();
		expect(document.querySelector('[data-slot="active-search-banner"]')?.textContent).toContain(
			'tag:ops',
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Search chats: tag:ops' }));
		expect(onOpenSearchDialog).toHaveBeenCalledTimes(1);

		await fireEvent.click(screen.getByRole('button', { name: 'Unread' }));
		expect(onApplyPillSearch).toHaveBeenCalledTimes(1);

		await fireEvent.click(screen.getByRole('button', { name: 'Clear search' }));
		expect(onClearActiveQuery).toHaveBeenCalledTimes(1);
		expect(onOpenSearchDialog).toHaveBeenCalledTimes(1);
	});

	it('highlights a matching sidebar pill and clears the active search when pressed again', async () => {
		const onApplyPillSearch = vi.fn();
		const onClearActiveQuery = vi.fn();

		render(SidebarSearchContext, {
			sidebarPillSearches: [createSavedSearch('search-1', 'Unread', 'status:unread')],
			activeQuery: ' status:unread ',
			onOpenSearchDialog: vi.fn(),
			onApplyPillSearch,
			onClearActiveQuery,
		});

		const pill = screen.getByRole('button', { name: 'Unread' });
		expect(pill.getAttribute('aria-pressed')).toBe('true');
		expect(pill.className).toContain('border-sidebar-ring');
		expect(pill.className).toContain('text-sidebar-foreground');
		expect(document.querySelector('[data-slot="active-search-banner"]')).toBeNull();

		await fireEvent.click(pill);
		expect(onApplyPillSearch).not.toHaveBeenCalled();
		expect(onClearActiveQuery).toHaveBeenCalledTimes(1);
	});

	it('tightens the top dock seam when search context sits below the controls row', () => {
		render(SidebarSearchContext, {
			sidebarPillSearches: [createSavedSearch('search-1', 'Unread', 'status:unread')],
			activeQuery: 'status:unread',
			hasAdjacentControlsRow: true,
			onOpenSearchDialog: vi.fn(),
			onApplyPillSearch: vi.fn(),
			onClearActiveQuery: vi.fn(),
		});

		const topContext = document.querySelector('[data-slot="sidebar-search-context"]');
		expect(topContext?.className).toContain('border-b');
		expect(topContext?.className).toContain('px-2');
		expect(topContext?.className).toContain('pb-2');
		expect(topContext?.className).not.toContain('pt-');
		expect(topContext?.className).not.toContain('py-2');
		const topChildSlots = Array.from(topContext?.children ?? []).map((element) =>
			element.getAttribute('data-slot'),
		);
		expect(topChildSlots).toEqual(['sidebar-search-pills']);
	});

	it('omits sidebar search context when there are no pills and no active query', () => {
		render(SidebarSearchContext, {
			sidebarPillSearches: [],
			activeQuery: '',
			onOpenSearchDialog: vi.fn(),
			onApplyPillSearch: vi.fn(),
			onClearActiveQuery: vi.fn(),
		});

		expect(document.querySelector('[data-slot="sidebar-search-pills"]')).toBeNull();
		expect(document.querySelector('[data-slot="active-search-banner"]')).toBeNull();
	});

	it('renders the controls row above the search context', () => {
		render(SidebarSearchDock, {
			isLoading: false,
			visibleUnreadCount: 0,
			sidebarMenuSearches: [],
			sidebarPillSearches: [createSavedSearch('search-1', 'Unread', 'status:unread')],
			activeQuery: 'tag:ops',
			onOpenSearchDialog: vi.fn(),
			onCreateChat: vi.fn(),
			onMarkAllRead: vi.fn(),
			onApplySidebarMenuSearch: vi.fn(),
			onApplyPillSearch: vi.fn(),
			onClearActiveQuery: vi.fn(),
			onShowScheduledPrompts: vi.fn(),
			onShowPreambles: vi.fn(),
			onShowSnippets: vi.fn(),
			onShowWorkflows: vi.fn(),
			onShowUsage: vi.fn(),
			onShowSettings: vi.fn(),
		});

		const topDock = document.querySelector('[data-slot="sidebar-search-dock"]');
		const topChildSlots = Array.from(topDock?.children ?? []).map((element) =>
			element.getAttribute('data-slot'),
		);
		expect(topChildSlots).toEqual(['sidebar-controls-row', 'sidebar-search-context']);
	});

	it('supports button-based reordering for saved searches', async () => {
		const onReorder = vi.fn();

		render(SavedSearchManagerDialog, {
			open: true,
			searches: [
				createSavedSearch('search-1', 'Unread', 'status:unread'),
				createSavedSearch('search-2', 'Active', 'status:active'),
				createSavedSearch('search-3', 'Tagged', 'tag:ops'),
			],
			onClose: vi.fn(),
			onAdd: vi.fn(),
			onEdit: vi.fn(),
			onDelete: vi.fn(),
			onReorder,
		});

		const moveDownButton = await screen.findByRole('button', { name: 'Move Unread down' });
		await fireEvent.click(moveDownButton);

		expect(onReorder).toHaveBeenCalledWith(
			['search-1', 'search-2', 'search-3'],
			['search-2', 'search-1', 'search-3'],
		);
		expect(
			(screen.getByRole('button', { name: 'Move Unread up' }) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Move Tagged down' }) as HTMLButtonElement).disabled,
		).toBe(true);
	});

	it('requires at least one saved-search visibility target in the editor', async () => {
		render(SavedSearchEditorDialog, {
			editorState: {
				mode: 'create',
				title: '',
				query: 'status:active',
				showAsSidebarPill: false,
				showInSidebarMenu: false,
				showInSearchDialog: false,
			},
			onClose: vi.fn(),
			onSave: vi.fn(async () => undefined),
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(await screen.findByText('At least one visibility option is required')).toBeTruthy();
	});
});
