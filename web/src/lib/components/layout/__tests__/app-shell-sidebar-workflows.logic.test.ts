import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { buildSidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
import type {
	SidebarRowModel,
	SidebarVirtualRow,
	SidebarVirtualWorkflowRow,
	SidebarWorkflowFilter,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import {
	defaultSidebarGroupingFields,
	type SidebarGroupingSelection,
} from '$lib/sidebar/display/sidebar-preferences';
import type { SidebarSortMode } from '$lib/stores/local-settings.svelte';
import type { WorkflowSidebarResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import { AppShellSidebarWorkflows } from '../app-shell-sidebar-workflows.svelte.js';
import { AppShellWorkflowWorkspaceStub } from './AppShellWorkflowWorkspaceStub.svelte.js';
import { AppShellSidebarWorkflowSelectionStub } from './AppShellSidebarWorkflowSelectionStub.svelte.js';
import { chat, projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';

interface SidebarWorkflowRowsInput {
	readonly chats: SidebarRowModel;
	readonly allChats: readonly ChatSessionRecord[];
	readonly snapshot: WorkflowSidebarResponse | null;
	readonly stale: boolean;
	readonly filter: SidebarWorkflowFilter;
	readonly query: string;
	readonly chatOnlyFilter: boolean;
	readonly useBand: boolean;
	readonly selectedChatId: string | null;
	readonly selectedRunId: string | null;
	readonly expandedKeys: ReadonlySet<string>;
	readonly collapsedKeys: ReadonlySet<string>;
	readonly nestDelegatedChats: boolean;
	readonly separateArchivedBranches: boolean;
}

const mock = vi.hoisted(() => ({
	rows: [] as SidebarVirtualRow[],
	calls: [] as SidebarWorkflowRowsInput[],
	selectedAncestorKeys: [] as readonly string[],
}));

vi.mock('$lib/sidebar/display/sidebar-workflow-rows', () => ({
	buildSidebarWorkflowRows: (
		input: SidebarWorkflowRowsInput,
	): SidebarRowModel & { selectedAncestorKeys: readonly string[] } => {
		mock.calls.push(input);
		return {
			rows: mock.rows,
			visibleChatIds: [],
			matchingChatIds: [],
			actionableChatIds: [],
			selectedAncestorKeys: mock.selectedAncestorKeys,
		};
	},
}));

const context = vi.hoisted(() => ({
	current: null as {
		sessions: {
			orderedChats: ChatSessionRecord[];
			byId: Record<string, ChatSessionRecord>;
			readonly selectedChatId: string | null;
		};
		localSettings: {
			sidebarSortMode: SidebarSortMode;
			sidebarGroupingFields: SidebarGroupingSelection[];
			sidebarNestDelegatedChats: boolean;
			sidebarSeparateArchivedBranches: boolean;
		};
		sidebarSearch: {
			activeQuery: string;
			transcript: { transcriptSearchQuery: string };
		};
		workflows: AppShellWorkflowWorkspaceStub;
	} | null,
}));

vi.mock('$lib/context', () => ({
	getChatSessions: () => context.current!.sessions,
	getLocalSettings: () => context.current!.localSettings,
	getSidebarSearch: () => context.current!.sidebarSearch,
	getWorkflowWorkspace: () => context.current!.workflows,
}));

function sidebarRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-a',
		name: 'Release note',
		status: 'completed',
		origin: { kind: 'manual' },
		updatedAt: '2026-01-02T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		...overrides,
	};
}

function bandRow(isCollapsed = false, contains: readonly string[] = []): SidebarVirtualWorkflowRow {
	return {
		type: 'workflow-band',
		key: 'workflow-band',
		depth: 0,
		count: 1,
		isCollapsed,
		containsChat: (id) => contains.includes(id),
	};
}

function groupRow(
	key: string,
	isCollapsed = true,
	contains: readonly string[] = [],
): SidebarVirtualWorkflowRow {
	return {
		type: 'workflow-group',
		key,
		depth: 0,
		name: 'Group',
		count: 2,
		isCollapsed,
		containsChat: (id) => contains.includes(id),
		unread: 0,
		processing: 0,
		selected: false,
	};
}

function runRow(
	runId: string,
	isCollapsed = true,
	contains: readonly string[] = [],
	depth = 1,
): SidebarVirtualWorkflowRow {
	return {
		type: 'workflow-run',
		key: `run:${runId}`,
		depth,
		run: sidebarRun({ runId }),
		isCollapsed,
		collapsible: true,
		containsChat: (id) => contains.includes(id),
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
	};
}

function setup(
	overrides: {
		chats?: ChatSessionRecord[];
		runs?: WorkflowSidebarRun[];
		hasMoreTerminal?: boolean;
		query?: string;
		transcriptQuery?: string;
		sortMode?: SidebarSortMode;
		groupingFields?: SidebarGroupingSelection[];
		selectedRunId?: string | null;
		nestDelegatedChats?: boolean;
		separateArchivedBranches?: boolean;
	} = {},
) {
	const chats = overrides.chats ?? [chat('chat-a')];
	const workflows = new AppShellWorkflowWorkspaceStub();
	workflows.sidebar.snapshot =
		overrides.runs === undefined
			? null
			: { revision: 1, runs: overrides.runs, hasMoreTerminal: overrides.hasMoreTerminal ?? false };
	const selection = new AppShellSidebarWorkflowSelectionStub();
	selection.runId = overrides.selectedRunId ?? null;
	const sessions = {
		orderedChats: chats,
		byId: Object.fromEntries(chats.map((entry) => [entry.id, entry])),
		get selectedChatId() {
			return selection.chatId;
		},
	};
	const localSettings = {
		sidebarSortMode: overrides.sortMode ?? ('recent' as SidebarSortMode),
		sidebarGroupingFields: overrides.groupingFields ?? defaultSidebarGroupingFields(),
		sidebarNestDelegatedChats: overrides.nestDelegatedChats ?? true,
		sidebarSeparateArchivedBranches: overrides.separateArchivedBranches ?? false,
	};
	const sidebarSearch = {
		activeQuery: overrides.query ?? '',
		transcript: { transcriptSearchQuery: overrides.transcriptQuery ?? '' },
	};
	context.current = { sessions, localSettings, sidebarSearch, workflows };
	const chatProjection = buildSidebarChatListProjection(projectionInput(chats)).rowModel;
	const openRun = vi.fn();
	const openChat = vi.fn();
	const openLibrary = vi.fn();
	const helper = new AppShellSidebarWorkflows({
		getChatProjection: () => chatProjection,
		getSelectedRunId: () => selection.runId,
		openRun,
		openChat,
		openLibrary,
	});
	return {
		helper,
		workflows,
		sessions,
		selection,
		localSettings,
		sidebarSearch,
		openRun,
		openChat,
		openLibrary,
	};
}

function latestInput(helper: AppShellSidebarWorkflows): SidebarWorkflowRowsInput {
	void helper.projection;
	return mock.calls.at(-1)!;
}

beforeEach(() => {
	mock.rows = [];
	mock.calls = [];
	mock.selectedAncestorKeys = [];
});

describe('AppShellSidebarWorkflows', () => {
	it('passes the chat-only projection and default controls to the combined projection', () => {
		const runs = [sidebarRun()];
		const { helper, workflows } = setup({ runs, hasMoreTerminal: true, query: '  release  ' });

		const input = latestInput(helper);

		expect(input.allChats.map((entry) => entry.id)).toEqual(['chat-a']);
		expect(input.snapshot).toEqual({ revision: 1, runs, hasMoreTerminal: true });
		expect(input.stale).toBe(false);
		expect(input.filter).toBe('all');
		expect(input.query).toBe('release');
		expect(input.chatOnlyFilter).toBe(false);
		expect(input.useBand).toBe(false);
		expect(input.selectedChatId).toBeNull();
		expect(input.selectedRunId).toBeNull();
		expect([...input.expandedKeys]).toEqual([]);
		expect([...input.collapsedKeys]).toEqual([]);
		expect(input.nestDelegatedChats).toBe(true);
		expect(input.separateArchivedBranches).toBe(false);
		expect(helper.controls).toBe(helper);
		expect(workflows.sidebar.stale).toBe(false);
	});

	it('passes delegation and archived branch settings to the combined projection', () => {
		const { helper } = setup({ nestDelegatedChats: false, separateArchivedBranches: true });
		const input = latestInput(helper);
		expect(input.nestDelegatedChats).toBe(false);
		expect(input.separateArchivedBranches).toBe(true);
	});

	it.each([
		{ query: '', transcriptQuery: '', expected: false },
		{ query: 'release', transcriptQuery: '', expected: false },
		{ query: 'release', transcriptQuery: 'release', expected: true },
		{ query: 'tag:bug', transcriptQuery: '', expected: true },
		{ query: 'release tag:bug', transcriptQuery: '', expected: true },
		{ query: 'status:unread', transcriptQuery: '', expected: true },
		{ query: 'agent:claude', transcriptQuery: '', expected: true },
		{ query: 'title:release', transcriptQuery: '', expected: true },
	])(
		'computes chatOnlyFilter for query %j and transcript query %j',
		({ query, transcriptQuery, expected }) => {
			const { helper } = setup({ query, transcriptQuery });
			expect(latestInput(helper).chatOnlyFilter).toBe(expected);
		},
	);

	it.each([
		{
			sortMode: 'manual' as const,
			groupingFields: defaultSidebarGroupingFields(),
			expected: true,
		},
		{
			sortMode: 'recent' as const,
			groupingFields: [{ field: 'executor' as const, enabled: true }],
			expected: true,
		},
		{
			sortMode: 'recent' as const,
			groupingFields: defaultSidebarGroupingFields(),
			expected: false,
		},
	])(
		'uses the runs band only for manual sort or enabled grouping',
		({ sortMode, groupingFields, expected }) => {
			const { helper } = setup({ sortMode, groupingFields });
			expect(latestInput(helper).useBand).toBe(expected);
		},
	);

	it('updates the projection filter through setFilter', () => {
		const { helper } = setup({ runs: [sidebarRun()] });
		expect(latestInput(helper).filter).toBe('all');

		helper.setFilter('workflows');
		expect(latestInput(helper).filter).toBe('workflows');
		expect(helper.filter).toBe('workflows');
		expect(helper.controls.filter).toBe('workflows');

		helper.setFilter('chats');
		expect(latestInput(helper).filter).toBe('chats');
	});

	it('toggles workflow rows with expanded and collapsed key overrides', () => {
		mock.rows = [bandRow(false), runRow('run-a', true)];
		const { helper } = setup({ runs: [sidebarRun()] });
		latestInput(helper);

		helper.toggle('run:run-a');
		let input = latestInput(helper);
		expect([...input.expandedKeys]).toEqual(['run:run-a']);
		expect([...input.collapsedKeys]).toEqual([]);

		helper.toggle('workflow-band');
		input = latestInput(helper);
		expect([...input.expandedKeys]).toEqual(['run:run-a']);
		expect([...input.collapsedKeys]).toEqual(['workflow-band']);
	});

	it('expands containing workflow rows when opening a chat', () => {
		mock.rows = [bandRow(false, ['chat-a']), runRow('run-a', true, ['chat-a'])];
		const { helper, openChat, selection } = setup({ runs: [sidebarRun()] });
		latestInput(helper);
		mock.selectedAncestorKeys = ['workflow-band', 'run:run-a'];

		helper.openChat('chat-a');
		selection.chatId = 'chat-a';
		helper.reconcile();

		expect(openChat).toHaveBeenCalledWith('chat-a');
		const input = latestInput(helper);
		expect([...input.expandedKeys]).toEqual(['workflow-band', 'run:run-a']);
	});

	it('expands the band and parent group when opening a run', () => {
		mock.rows = [bandRow(), groupRow('run-group:g', true), runRow('run-a', true, [], 1)];
		const { helper, openRun, selection } = setup({ runs: [sidebarRun()] });
		latestInput(helper);
		mock.selectedAncestorKeys = ['run:run-a', 'workflow-band', 'run-group:g'];

		helper.openRun('run-a');
		selection.runId = 'run-a';
		helper.reconcile();

		expect(openRun).toHaveBeenCalledWith('run-a');
		const input = latestInput(helper);
		expect([...input.expandedKeys]).toEqual(['run:run-a', 'workflow-band', 'run-group:g']);
	});

	it('reveals selected chats and runs on reconcile', () => {
		mock.rows = [
			bandRow(false, ['chat-a']),
			groupRow('run-group:g', true),
			runRow('run-a', true, ['chat-a'], 1),
		];
		const { helper, selection } = setup({ runs: [sidebarRun()] });
		latestInput(helper);

		mock.selectedAncestorKeys = ['workflow-band', 'run:run-a'];
		selection.chatId = 'chat-a';
		helper.reconcile();
		expect([...latestInput(helper).expandedKeys]).toEqual(['workflow-band', 'run:run-a']);

		mock.selectedAncestorKeys = ['workflow-band', 'run-group:g', 'run:run-a'];
		selection.runId = 'run-a';
		helper.reconcile();
		const input = latestInput(helper);
		expect(input.selectedRunId).toBe('run-a');
		expect([...input.expandedKeys]).toEqual(['workflow-band', 'run:run-a', 'run-group:g']);
	});

	it('prunes expansion keys for runs that are no longer present', () => {
		mock.rows = [bandRow(), runRow('run-a', true)];
		const { helper } = setup({ runs: [sidebarRun()] });
		latestInput(helper);

		helper.toggle('run:run-b');
		expect([...latestInput(helper).expandedKeys]).toEqual(['run:run-b']);

		helper.reconcile();
		expect([...latestInput(helper).expandedKeys]).toEqual([]);
	});

	it('clears filter and expansion when the workflow owner changes', () => {
		mock.rows = [bandRow(), runRow('run-a', true)];
		const { helper, workflows } = setup({ runs: [sidebarRun()] });
		helper.reconcile();
		latestInput(helper);

		helper.setFilter('workflows');
		helper.toggle('run:run-a');
		expect(latestInput(helper).filter).toBe('workflows');
		expect([...latestInput(helper).expandedKeys]).toEqual(['run:run-a']);

		workflows.sidebar.ownerGeneration += 1;
		workflows.sidebar.generation += 1;
		helper.reconcile();

		const input = latestInput(helper);
		expect(input.filter).toBe('all');
		expect([...input.expandedKeys]).toEqual([]);
		expect([...input.collapsedKeys]).toEqual([]);
	});

	it('keeps filter and clears expansion when the sidebar generation changes', () => {
		mock.rows = [bandRow(), runRow('run-a', true)];
		const { helper, workflows } = setup({ runs: [sidebarRun()] });
		helper.reconcile();
		latestInput(helper);

		helper.setFilter('workflows');
		helper.toggle('run:run-a');
		helper.toggle('workflow-band');
		expect(latestInput(helper).filter).toBe('workflows');

		workflows.sidebar.generation += 1;
		helper.reconcile();

		const input = latestInput(helper);
		expect(input.filter).toBe('workflows');
		expect([...input.expandedKeys]).toEqual([]);
		expect([...input.collapsedKeys]).toEqual([]);
	});

	it('exposes sidebar state, chat titles, retry and library controls', () => {
		const { helper, workflows, openLibrary } = setup({
			chats: [chat('chat-a', { title: 'Alpha' })],
		});
		workflows.sidebar.loading = true;
		workflows.sidebar.failed = true;
		workflows.sidebar.stale = true;
		workflows.sidebar.snapshot = { revision: 2, runs: [], hasMoreTerminal: true };

		expect(helper.loading).toBe(true);
		expect(helper.failed).toBe(true);
		expect(helper.stale).toBe(true);
		expect(helper.hasMoreTerminal).toBe(true);
		expect(helper.chatTitle('chat-a')).toBe('Alpha');
		expect(helper.chatTitle('missing')).toBe('');

		helper.retry();
		expect(workflows.sidebar.retryCalls).toBe(1);

		helper.openLibrary();
		expect(openLibrary).toHaveBeenCalledOnce();
	});
});
