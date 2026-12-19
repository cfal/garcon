import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import {
	buildSidebarRowModel,
	type SidebarChatListProjection,
} from '$lib/sidebar/display/sidebar-row-model';
import { buildSidebarWorkflowRows } from '$lib/sidebar/display/sidebar-workflow-rows';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import type {
	SidebarVirtualWorkflowBandRow,
	SidebarVirtualWorkflowRow,
	SidebarVirtualWorkflowRunRow,
	SidebarWorkflowFilter,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import {
	chat as sidebarChat,
	projectionInput,
} from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import SidebarChatListHost from './SidebarChatListHost.svelte';
import SidebarHost from './SidebarHost.svelte';

vi.mock('$lib/paraglide/messages.js', async (importOriginal) => {
	const original = await importOriginal<typeof import('$lib/paraglide/messages.js')>();
	return {
		...original,
		sidebar_workflow_filter_all: () => 'All',
		sidebar_workflow_filter_chats: () => 'Chats',
		sidebar_workflow_filter_workflows: () => 'Workflows',
		sidebar_workflow_filter_label: () => 'Sidebar filter',
		sidebar_workflow_filter_loading: () => 'Loading workflow runs...',
		sidebar_workflow_filter_failed: () => 'Workflow runs could not be loaded.',
		sidebar_workflow_filter_stale: () => 'Showing saved workflow runs.',
		sidebar_workflow_filter_waiting: () => 'Waiting to reconnect to load workflow runs',
		sidebar_workflow_filter_retry: () => 'Retry',
		sidebar_workflow_filter_partial: () => 'View all in Library',
		sidebar_workflow_filter_empty_title: () => 'No workflow runs yet',
		sidebar_workflow_filter_empty_hint: () => 'Start a workflow from the Library.',
		sidebar_workflow_filter_open_library: () => 'Open Library',
		sidebar_workflow_filter_no_matches: () => 'No matching chats or workflow runs',
		sidebar_workflow_filter_no_matching_runs: () => 'No matching workflow runs',
	};
});

interface ControlsFixture {
	controls: SidebarWorkflowControls;
	calls: {
		setFilter: ReturnType<typeof vi.fn>;
		toggle: ReturnType<typeof vi.fn>;
		openRun: ReturnType<typeof vi.fn>;
		openChat: ReturnType<typeof vi.fn>;
		openLibrary: ReturnType<typeof vi.fn>;
		retry: ReturnType<typeof vi.fn>;
	};
}

function makeControls(
	overrides: Partial<
		Pick<
			SidebarWorkflowControls,
			'filter' | 'loading' | 'failed' | 'stale' | 'hasSnapshot' | 'hasMoreTerminal'
		>
	> = {},
): ControlsFixture {
	const calls = {
		setFilter: vi.fn(),
		toggle: vi.fn(),
		openRun: vi.fn(),
		openChat: vi.fn(),
		openLibrary: vi.fn(),
		retry: vi.fn(),
	};
	const controls: SidebarWorkflowControls = {
		filter: overrides.filter ?? 'all',
		loading: overrides.loading ?? false,
		failed: overrides.failed ?? false,
		stale: overrides.stale ?? false,
		hasSnapshot: overrides.hasSnapshot ?? false,
		hasMoreTerminal: overrides.hasMoreTerminal ?? false,
		setFilter: calls.setFilter,
		toggle: calls.toggle,
		openRun: calls.openRun,
		openChat: calls.openChat,
		chatTitle: (chatId) => `Chat ${chatId}`,
		openLibrary: calls.openLibrary,
		retry: calls.retry,
	};
	return { controls, calls };
}

function makeChat(index: number): ChatSessionRecord {
	return {
		id: `chat-${index}`,
		projectPath: '/tmp/project',
		orderGroup: 'normal',
		title: `Chat ${index}`,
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
		lastMessage: `Chat ${index} preview`,
		tags: [],
		firstMessage: `Chat ${index} first`,
		parentChatId: null,
		lineage: null,
		agentOwnershipEpoch: null,
	};
}

function makeRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-1',
		name: 'Release check',
		status: 'running',
		origin: { kind: 'manual' },
		definitionId: 'definition-1',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 1,
		attention: {
			running: 1,
			awaitingDecision: 0,
			failed: 0,
			unknown: 0,
			budgetLimited: 0,
		},
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		...overrides,
	};
}

function makeRunRow(overrides: Partial<SidebarVirtualWorkflowRunRow> = {}): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		key: 'run:run-1',
		depth: 0,
		run: makeRun(),
		isCollapsed: true,
		collapsible: true,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
		...overrides,
	};
}

function makeBandRow(overrides: Partial<SidebarVirtualWorkflowBandRow> = {}): SidebarVirtualWorkflowBandRow {
	return {
		type: 'workflow-band',
		key: 'workflow-band',
		depth: 0,
		count: 2,
		isCollapsed: false,
		containsChat: () => false,
		...overrides,
	};
}

function makeProjection(rows: SidebarVirtualWorkflowRow[]): SidebarChatListProjection {
	return {
		rowModel: {
			rows,
			visibleChatIds: [],
			matchingChatIds: [],
			actionableChatIds: [],
		},
	};
}

function makeUnreadChat(id: string): ChatSessionRecord {
	return sidebarChat(id, {
		title: `Chat ${id}`,
		isUnread: true,
		lastActivityAt: '2026-01-01T00:00:00.000Z',
	});
}

function buildWorkflowProjection(
	chats: ChatSessionRecord[],
	runs: WorkflowSidebarRun[],
	filter: SidebarWorkflowFilter,
	expandedKeys: readonly string[] = [],
): SidebarChatListProjection {
	const nestDelegatedChats = false;
	const separateArchivedBranches = false;
	const chatModel = buildSidebarRowModel(
		projectionInput(chats, {
			groupingFields: [],
			nestDelegatedChats,
			separateArchivedBranches,
			sortMode: 'manual',
		}),
	);
	if (filter === 'chats') return { rowModel: chatModel };
	return {
		rowModel: buildSidebarWorkflowRows({
			chats: chatModel,
			allChats: chats,
			snapshot: { revision: 1, runs, hasMoreTerminal: false },
			stale: false,
			filter,
			query: '',
			chatOnlyFilter: false,
			useBand: false,
			selectedChatId: null,
			selectedRunId: null,
			expandedKeys: new Set(expandedKeys),
			collapsedKeys: new Set(),
			nestDelegatedChats,
			separateArchivedBranches,
		}),
	};
}

async function openActionsMenu(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
	await screen.findByRole('menuitem', { name: 'Mark all as read' });
}

afterEach(cleanup);

describe('sidebar workflow filters', () => {
	it('exposes a native radio group with accessible names and data hooks', async () => {
		const { controls, calls } = makeControls();
		render(SidebarHost, {
			props: { chats: [], workflowControls: controls, autoLoadSavedSearches: false },
		});

		const group = screen.getByRole('group', { name: 'Sidebar filter' });
		expect(group.hasAttribute('data-sidebar-workflow-filter')).toBe(true);

		const all = screen.getByRole('radio', { name: 'All' }) as HTMLInputElement;
		const chats = screen.getByRole('radio', { name: 'Chats' }) as HTMLInputElement;
		const workflows = screen.getByRole('radio', { name: 'Workflows' }) as HTMLInputElement;
		expect(all.type).toBe('radio');
		expect(chats.type).toBe('radio');
		expect(workflows.type).toBe('radio');
		expect(all.name).toBe(chats.name);
		expect(chats.name).toBe(workflows.name);
		expect(all.checked).toBe(true);
		expect(all.getAttribute('data-sidebar-workflow-filter-option')).toBe('all');
		expect(chats.getAttribute('data-sidebar-workflow-filter-option')).toBe('chats');
		expect(workflows.getAttribute('data-sidebar-workflow-filter-option')).toBe('workflows');

		await fireEvent.click(workflows);
		expect(calls.setFilter).toHaveBeenCalledExactlyOnceWith('workflows');
	});

	it.each<SidebarWorkflowFilter>(['all', 'chats', 'workflows'])(
		'reflects the active %s filter on narrow screens',
		(filter) => {
			const { controls } = makeControls({ filter });
			render(SidebarHost, {
				props: {
					chats: [],
					workflowControls: controls,
					isMobile: true,
					autoLoadSavedSearches: false,
				},
			});
			const active = screen.getByRole('radio', { name: filter === 'all' ? 'All' : filter === 'chats' ? 'Chats' : 'Workflows' }) as HTMLInputElement;
			expect(active.checked).toBe(true);
			expect(screen.getByRole('group', { name: 'Sidebar filter' })).toBeTruthy();
		},
	);

	it('keeps the sidebar actions menu available beside the filters', async () => {
		const { controls } = makeControls();
		render(SidebarHost, {
			props: { chats: [], workflowControls: controls, autoLoadSavedSearches: false },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		expect(await screen.findByRole('menuitem', { name: 'Workflows' })).toBeTruthy();
	});

	it.each([
		['workflows', false],
		['all', true],
		['chats', true],
	] as const)('gates the reorder preset affordance in %s', async (filter, visible) => {
		const { controls } = makeControls({ filter });
		const view = render(SidebarHost, {
			props: {
				chats: [makeChat(1)],
				workflowControls: controls,
				autoLoadSavedSearches: false,
			},
		});
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		await screen.findByRole('menuitem', { name: 'Workflows' });
		const reorder = screen.queryByRole('menuitem', { name: 'Reorder chats' });
		if (visible) expect(reorder).toBeTruthy();
		else expect(reorder).toBeNull();
		view.unmount();
	});
});

describe('sidebar workflow list states', () => {
	it('renders a run-only workspace without chats', () => {
		const { controls } = makeControls();
		const row = makeRunRow();
		render(SidebarChatListHost, {
			props: {
				chats: [],
				workflowControls: controls,
				projection: makeProjection([row]),
			},
		});
		expect(screen.queryByText('No chats yet')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-run="run-1"]')).toBeTruthy();
		expect(screen.getByText('Release check')).toBeTruthy();
	});

	it('keeps a run visible for an active search result', () => {
		const { controls } = makeControls();
		render(SidebarChatListHost, {
			props: {
				chats: [],
				searchFilter: 'release',
				workflowControls: controls,
				projection: makeProjection([makeRunRow()]),
			},
		});
		expect(screen.queryByText('No matching chats or workflow runs')).toBeNull();
		expect(screen.getByText('Release check')).toBeTruthy();
	});

	it('shows workflow loading without treating it as an empty list', () => {
		const { controls } = makeControls({ filter: 'workflows', loading: true });
		render(SidebarChatListHost, {
			props: { chats: [], workflowControls: controls },
		});
		const status = document.querySelector('[data-sidebar-workflow-status="loading"]');
		expect(status).toBeTruthy();
		expect(screen.getByText('Loading workflow runs...')).toBeTruthy();
		expect(screen.queryByText('No workflow runs yet')).toBeNull();
		expect(screen.queryByText('No chats yet')).toBeNull();
		expect(screen.queryByRole('button', { name: 'New Chat' })).toBeNull();
	});

	it('shows a retryable failure state without a band row', async () => {
		const { controls, calls } = makeControls({ filter: 'workflows', failed: true });
		render(SidebarChatListHost, {
			props: { chats: [], workflowControls: controls },
		});
		expect(document.querySelector('[data-sidebar-workflow-status="failed"]')).toBeTruthy();
		expect(screen.queryByText('No chats yet')).toBeNull();
		expect(screen.queryByRole('button', { name: 'New Chat' })).toBeNull();
		const retry = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]');
		expect(retry).toBeTruthy();
		await fireEvent.click(retry!);
		expect(calls.retry).toHaveBeenCalledOnce();
	});

	it('keeps ordinary chat creation available during workflow loading in All', async () => {
		const { controls } = makeControls({ filter: 'all', loading: true });
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('No chats yet')).toBeTruthy();
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBe('loading');
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('keeps ordinary chat creation available during workflow failure in All', async () => {
		const { controls, calls } = makeControls({ filter: 'all', failed: true });
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('No chats yet')).toBeTruthy();
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBe('failed');
		const retry = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]');
		expect(retry).toBeTruthy();
		await fireEvent.click(retry!);
		expect(calls.retry).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('does not insert a status strip during a healthy refresh with visible chats', () => {
		const { controls } = makeControls({
			filter: 'all',
			loading: true,
			stale: false,
			failed: false,
			hasSnapshot: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-status="loading"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.queryByText('Loading workflow runs...')).toBeNull();
	});

	it('does not insert a status strip during a healthy refresh with visible workflow rows', () => {
		const { controls } = makeControls({
			filter: 'workflows',
			loading: true,
			stale: false,
			failed: false,
			hasSnapshot: true,
		});
		render(SidebarChatListHost, {
			props: {
				chats: [],
				workflowControls: controls,
				projection: makeProjection([makeRunRow()]),
			},
		});
		expect(document.querySelector('[data-sidebar-workflow-run="run-1"]')).toBeTruthy();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-status="loading"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.queryByText('Loading workflow runs...')).toBeNull();
	});

	it('keeps the partial history action stable during a healthy refresh with a snapshot', () => {
		const { controls } = makeControls({
			filter: 'all',
			loading: true,
			stale: false,
			failed: false,
			hasSnapshot: true,
			hasMoreTerminal: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBeNull();
		expect(strip?.querySelector('[data-sidebar-workflow-library-link]')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.queryByText('Loading workflow runs...')).toBeNull();
	});

	it('hides Retry while refreshing a stale snapshot', () => {
		const { controls } = makeControls({
			filter: 'all',
			loading: true,
			stale: true,
			hasSnapshot: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBeNull();
		expect(strip?.getAttribute('data-sidebar-workflow-stale')).toBe('true');
		expect(strip?.textContent).toContain('Showing saved workflow runs.');
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.queryByText('Loading workflow runs...')).toBeNull();
	});

	it('shows waiting-to-reconnect status in Workflows without empty or stale claims', () => {
		const { controls } = makeControls({
			filter: 'workflows',
			stale: true,
			loading: false,
			failed: false,
			hasSnapshot: false,
		});
		render(SidebarChatListHost, {
			props: { chats: [], workflowControls: controls },
		});
		expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-workflow-status="waiting"]')).toBeTruthy();
		expect(screen.queryByText('Showing saved workflow runs.')).toBeNull();
		expect(screen.queryByText('No workflow runs yet')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
	});

	it('shows waiting-to-reconnect status in All and keeps New Chat', async () => {
		const { controls } = makeControls({
			filter: 'all',
			stale: true,
			loading: false,
			failed: false,
			hasSnapshot: false,
		});
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')?.getAttribute('data-sidebar-workflow-status')).toBe('waiting');
		expect(screen.getByText('No chats yet')).toBeTruthy();
		expect(screen.queryByText('Showing saved workflow runs.')).toBeNull();
		expect(screen.queryByText('No workflow runs yet')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('shows waiting-to-reconnect status above visible chats in All', () => {
		const { controls } = makeControls({
			filter: 'all',
			stale: true,
			loading: false,
			failed: false,
			hasSnapshot: false,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
		expect(screen.queryByText('Showing saved workflow runs.')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
	});

	it('keeps visible chats usable while showing workflow failure and retry', async () => {
		const { controls, calls } = makeControls({
			filter: 'all',
			failed: true,
			stale: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBe('failed');
		expect(strip?.getAttribute('data-sidebar-workflow-stale')).toBe('true');
		const retry = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]');
		expect(retry).toBeTruthy();
		await fireEvent.click(retry!);
		expect(calls.retry).toHaveBeenCalledOnce();
	});

	it('shows stale retry and the partial history link without a band row', async () => {
		const { controls, calls } = makeControls({
			filter: 'all',
			stale: true,
			hasSnapshot: true,
			hasMoreTerminal: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		expect(screen.getByText('Showing saved workflow runs.')).toBeTruthy();
		const retry = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]');
		const library = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-library-link]');
		expect(retry).toBeTruthy();
		expect(library).toBeTruthy();
		await fireEvent.click(retry!);
		await fireEvent.click(library!);
		expect(calls.retry).toHaveBeenCalledOnce();
		expect(calls.openLibrary).toHaveBeenCalledOnce();
	});

	it('does not duplicate band-row retry and library controls', async () => {
		const { controls, calls } = makeControls({
			filter: 'all',
			failed: true,
			stale: true,
			hasMoreTerminal: true,
		});
		render(SidebarChatListHost, {
			props: {
				chats: [],
				workflowControls: controls,
				projection: makeProjection([makeBandRow()]),
			},
		});
		expect(
			document.querySelector('[data-slot="sidebar-workflow-status"]')?.getAttribute(
				'data-sidebar-workflow-status',
			),
		).toBe('failed');
		expect(document.querySelectorAll('[data-sidebar-workflow-retry]')).toHaveLength(1);
		expect(document.querySelectorAll('[data-sidebar-workflow-library-link]')).toHaveLength(1);
		await fireEvent.click(document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]')!);
		await fireEvent.click(
			document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-library-link]')!,
		);
		expect(calls.retry).toHaveBeenCalledOnce();
		expect(calls.openLibrary).toHaveBeenCalledOnce();
	});

	it('keeps stale retry available when a band row is present', async () => {
		const { controls, calls } = makeControls({
			filter: 'all',
			stale: true,
			hasSnapshot: true,
			hasMoreTerminal: true,
		});
		render(SidebarChatListHost, {
			props: {
				chats: [],
				workflowControls: controls,
				projection: makeProjection([makeBandRow()]),
			},
		});
		expect(document.querySelectorAll('[data-sidebar-workflow-retry]')).toHaveLength(1);
		expect(document.querySelectorAll('[data-sidebar-workflow-library-link]')).toHaveLength(1);
		await fireEvent.click(document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]')!);
		expect(calls.retry).toHaveBeenCalledOnce();
	});

	it('keeps chat-only filtering free of workflow status and runs', () => {
		const { controls } = makeControls({
			filter: 'chats',
			failed: true,
			hasMoreTerminal: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [], workflowControls: controls },
		});
		expect(screen.getByText('No chats yet')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-workflow-status]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-library-link]')).toBeNull();
	});

	it('shows the workflow empty state and opens the library', async () => {
		const { controls, calls } = makeControls({ filter: 'workflows', hasSnapshot: true });
		render(SidebarChatListHost, {
			props: { chats: [], workflowControls: controls },
		});
		expect(screen.getByText('No workflow runs yet')).toBeTruthy();
		expect(screen.getByText('Start a workflow from the Library.')).toBeTruthy();
		const library = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-open-library]');
		expect(library).toBeTruthy();
		await fireEvent.click(library!);
		expect(calls.openLibrary).toHaveBeenCalledOnce();
	});

	it('uses workflow-aware search empty states', () => {
		const workflows = makeControls({ filter: 'workflows', hasSnapshot: true });
		const first = render(SidebarChatListHost, {
			props: { chats: [], searchFilter: 'zzz', workflowControls: workflows.controls },
		});
		expect(screen.getByText('No matching workflow runs')).toBeTruthy();
		first.unmount();

		const all = makeControls({ filter: 'all', hasSnapshot: true });
		const second = render(SidebarChatListHost, {
			props: { chats: [], searchFilter: 'zzz', workflowControls: all.controls },
		});
		expect(screen.getByText('No matching chats or workflow runs')).toBeTruthy();
		second.unmount();

		const chats = makeControls({ filter: 'chats' });
		render(SidebarChatListHost, {
			props: { chats: [], searchFilter: 'zzz', workflowControls: chats.controls },
		});
		expect(screen.getByText('No matching chats')).toBeTruthy();
	});

	it.each(['workflows', 'all'] as const)(
		'waits for the first snapshot when never connected in %s',
		async (filter) => {
			const { controls } = makeControls({
				filter,
				stale: false,
				loading: false,
				failed: false,
				hasSnapshot: false,
			});
			const onNewChat = vi.fn();
			render(SidebarChatListHost, {
				props: { chats: [], onNewChat, workflowControls: controls },
			});
			expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
			expect(document.querySelector('[data-sidebar-workflow-status="waiting"]')).toBeTruthy();
			expect(screen.queryByText('Showing saved workflow runs.')).toBeNull();
			expect(screen.queryByText('No workflow runs yet')).toBeNull();
			expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
			if (filter === 'all') {
				expect(screen.getByText('No chats yet')).toBeTruthy();
				await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
				expect(onNewChat).toHaveBeenCalledOnce();
			} else {
				expect(screen.queryByText('No chats yet')).toBeNull();
			}
		},
	);

	it.each(['workflows', 'all'] as const)(
		'does not claim no-match results without a snapshot in %s',
		(filter) => {
			const { controls } = makeControls({
				filter,
				stale: false,
				loading: false,
				failed: false,
				hasSnapshot: false,
			});
			render(SidebarChatListHost, {
				props: { chats: [], searchFilter: 'zzz', workflowControls: controls },
			});
			expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
			expect(screen.queryByText('No matching workflow runs')).toBeNull();
			expect(screen.queryByText('No matching chats or workflow runs')).toBeNull();
			expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
			if (filter === 'all') expect(screen.getByText('No matching chats')).toBeTruthy();
		},
	);
});

describe('sidebar workflow mark all as read', () => {
	it('does not offer mark all as read for unrelated chats in Workflows with no displayed chats', async () => {
		const chats = [makeUnreadChat('chat-unrelated')];
		const run = makeRun({ runId: 'run-1', links: [] });
		const { controls } = makeControls({ filter: 'workflows' });
		const onMarkChatsRead = vi.fn();
		render(SidebarHost, {
			props: {
				chats,
				projection: buildWorkflowProjection(chats, [run], 'workflows'),
				workflowControls: controls,
				onMarkChatsRead,
				autoLoadSavedSearches: false,
			},
		});
		await openActionsMenu();
		const item = screen.getByRole('menuitem', { name: 'Mark all as read' });
		expect(item.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(item);
		expect(onMarkChatsRead).not.toHaveBeenCalled();
	});

	it('marks only displayed actionable unread chats in Workflows', async () => {
		const chats = [makeUnreadChat('chat-owned'), makeUnreadChat('chat-unrelated')];
		const run = makeRun({
			runId: 'run-1',
			links: [{ operationId: 'op-1', attempt: 1, chatId: 'chat-owned', attemptCount: 1 }],
		});
		const { controls } = makeControls({ filter: 'workflows' });
		const onMarkChatsRead = vi.fn();
		render(SidebarHost, {
			props: {
				chats,
				projection: buildWorkflowProjection(chats, [run], 'workflows', ['run:run-1']),
				workflowControls: controls,
				onMarkChatsRead,
				autoLoadSavedSearches: false,
			},
		});
		await openActionsMenu();
		const item = screen.getByRole('menuitem', { name: 'Mark all as read' });
		expect(item.getAttribute('aria-disabled')).not.toBe('true');
		await fireEvent.click(item);
		expect(onMarkChatsRead).toHaveBeenCalledExactlyOnceWith(['chat-owned']);
	});

	it('preserves chat-only mark all as read behavior', async () => {
		const chats = [makeUnreadChat('chat-a'), makeUnreadChat('chat-b')];
		const { controls } = makeControls({ filter: 'chats' });
		const onMarkChatsRead = vi.fn();
		const projection: SidebarChatListProjection = {
			rowModel: {
				rows: [],
				visibleChatIds: [],
				matchingChatIds: ['chat-a', 'chat-b'],
				actionableChatIds: ['chat-a'],
			},
		};
		render(SidebarHost, {
			props: {
				chats,
				projection,
				workflowControls: controls,
				onMarkChatsRead,
				autoLoadSavedSearches: false,
			},
		});
		await openActionsMenu();
		const item = screen.getByRole('menuitem', { name: 'Mark all as read' });
		expect(item.getAttribute('aria-disabled')).not.toBe('true');
		await fireEvent.click(item);
		expect(onMarkChatsRead).toHaveBeenCalledExactlyOnceWith(['chat-a', 'chat-b']);
	});

	it('intersects unread chats with actionable chats in All', async () => {
		const chats = [makeUnreadChat('chat-a'), makeUnreadChat('chat-b')];
		const { controls } = makeControls({ filter: 'all' });
		const onMarkChatsRead = vi.fn();
		const projection: SidebarChatListProjection = {
			rowModel: {
				rows: [],
				visibleChatIds: [],
				matchingChatIds: ['chat-a', 'chat-b'],
				actionableChatIds: ['chat-a'],
			},
		};
		render(SidebarHost, {
			props: {
				chats,
				projection,
				workflowControls: controls,
				onMarkChatsRead,
				autoLoadSavedSearches: false,
			},
		});
		await openActionsMenu();
		const item = screen.getByRole('menuitem', { name: 'Mark all as read' });
		expect(item.getAttribute('aria-disabled')).not.toBe('true');
		await fireEvent.click(item);
		expect(onMarkChatsRead).toHaveBeenCalledExactlyOnceWith(['chat-a']);
	});
});
