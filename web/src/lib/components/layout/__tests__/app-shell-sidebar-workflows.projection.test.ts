import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import { buildSidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
import {
	sidebarWorkflowGroupKey,
	type SidebarVirtualWorkflowRow,
	type SidebarVirtualWorkflowRunRow,
	type SidebarWorkflowFilter,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import {
	defaultSidebarGroupingFields,
	type SidebarGroupingSelection,
} from '$lib/sidebar/display/sidebar-preferences';
import type { SidebarSortMode } from '$lib/stores/local-settings.svelte';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { sidebarRunGroupKey } from '$lib/workflows/runs/workflow-run-groups.js';
import { AppShellSidebarWorkflows } from '../app-shell-sidebar-workflows.svelte.js';
import { AppShellWorkflowWorkspaceStub } from './AppShellWorkflowWorkspaceStub.svelte.js';
import { AppShellSidebarWorkflowSelectionStub } from './AppShellSidebarWorkflowSelectionStub.svelte.js';
import { chat, projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';

interface ProjectionTestContext {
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
}

const context = vi.hoisted(() => ({ current: null as ProjectionTestContext | null }));

vi.mock('$lib/context', () => ({
	getChatSessions: () => context.current!.sessions,
	getLocalSettings: () => context.current!.localSettings,
	getSidebarSearch: () => context.current!.sidebarSearch,
	getWorkflowWorkspace: () => context.current!.workflows,
}));

function scheduledRun(
	runId: string,
	overrides: Partial<WorkflowSidebarRun> = {},
): WorkflowSidebarRun {
	return {
		runId,
		name: 'Nightly review',
		status: 'completed',
		origin: {
			kind: 'schedule',
			scheduleId: 'schedule-1',
			slotUtc: '2026-01-01T09:00:00Z',
		},
		definitionId: 'definition-1',
		updatedAt: '2026-01-01T09:00:00Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		...overrides,
	};
}

function groupKeyFor(run: WorkflowSidebarRun): string {
	const identity = sidebarRunGroupKey(run, false, false);
	if (identity === null) throw new Error('Expected a sidebar group identity');
	return sidebarWorkflowGroupKey(identity);
}

function linkedRun(
	runId: string,
	chatIds: readonly string[],
	overrides: Partial<WorkflowSidebarRun> = {},
): WorkflowSidebarRun {
	return scheduledRun(runId, {
		links: chatIds.map((chatId) => ({
			operationId: `op-${runId}-${chatId}`,
			attempt: 1,
			chatId,
			attemptCount: 1,
		})),
		...overrides,
	});
}

function setup(options: {
	runs: WorkflowSidebarRun[];
	sortMode: SidebarSortMode;
	filter?: SidebarWorkflowFilter;
	chats?: ChatSessionRecord[];
	nestDelegatedChats?: boolean;
	separateArchivedBranches?: boolean;
}) {
	const workflows = new AppShellWorkflowWorkspaceStub();
	workflows.sidebar.snapshot = {
		revision: 1,
		runs: options.runs,
		hasMoreTerminal: false,
	};
	const selection = new AppShellSidebarWorkflowSelectionStub();
	const chats = options.chats ?? [];
	const sessions = {
		orderedChats: chats,
		byId: Object.fromEntries(chats.map((entry) => [entry.id, entry])),
		get selectedChatId() {
			return selection.chatId;
		},
	};
	const nestDelegatedChats = options.nestDelegatedChats ?? true;
	const separateArchivedBranches = options.separateArchivedBranches ?? false;
	const localSettings = {
		sidebarSortMode: options.sortMode,
		sidebarGroupingFields: defaultSidebarGroupingFields(),
		sidebarNestDelegatedChats: nestDelegatedChats,
		sidebarSeparateArchivedBranches: separateArchivedBranches,
	};
	const sidebarSearch = {
		activeQuery: '',
		transcript: { transcriptSearchQuery: '' },
	};
	context.current = { sessions, localSettings, sidebarSearch, workflows };
	const chatProjection = buildSidebarChatListProjection(
		projectionInput(chats, { nestDelegatedChats, separateArchivedBranches }),
	).rowModel;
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
	if (options.filter) helper.setFilter(options.filter);
	helper.reconcile();
	return { helper, selection, workflows };
}

function workflowRow(
	helper: AppShellSidebarWorkflows,
	key: string,
): SidebarVirtualWorkflowRow | null {
	const row = helper.projection.rowModel.rows.find((candidate) => candidate.key === key);
	if (
		!row ||
		(row.type !== 'workflow-run' &&
			row.type !== 'workflow-group' &&
			row.type !== 'workflow-band')
	) {
		return null;
	}
	return row;
}

function workflowRunRow(
	helper: AppShellSidebarWorkflows,
	key: string,
): SidebarVirtualWorkflowRunRow | null {
	const row = workflowRow(helper, key);
	if (!row || row.type !== 'workflow-run') return null;
	return row;
}

beforeEach(() => {
	context.current = null;
});

describe('AppShellSidebarWorkflows projection reveal', () => {
	it('reveals a selected run inside a collapsed group and preserves other collapse keys', () => {
		const runA = scheduledRun('run-a');
		const runB = scheduledRun('run-b', { updatedAt: '2026-01-01T08:00:00Z' });
		const runC = scheduledRun('run-c', { definitionId: 'definition-2' });
		const runD = scheduledRun('run-d', {
			definitionId: 'definition-2',
			updatedAt: '2026-01-01T07:00:00Z',
		});
		const groupAKey = groupKeyFor(runA);
		const groupBKey = groupKeyFor(runC);
		const { helper, selection } = setup({
			runs: [runA, runB, runC, runD],
			sortMode: 'recent',
		});
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(true);
		expect(workflowRow(helper, 'run:run-a')).toBeNull();

		helper.toggle(groupBKey);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(false);
		helper.toggle(groupBKey);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(true);

		selection.runId = 'run-a';
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRunRow(helper, 'run:run-a')?.selected).toBe(true);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(true);

		helper.toggle(groupAKey);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
		expect(workflowRow(helper, 'run:run-a')).toBeNull();
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(true);

		selection.runId = 'run-b';
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRunRow(helper, 'run:run-b')?.selected).toBe(true);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(true);
	});

	it('reveals a selected run inside a collapsed band and group while preserving other collapse keys', () => {
		const runA = scheduledRun('run-a');
		const runB = scheduledRun('run-b', { updatedAt: '2026-01-01T08:00:00Z' });
		const runC = scheduledRun('run-c', { definitionId: 'definition-2' });
		const runD = scheduledRun('run-d', {
			definitionId: 'definition-2',
			updatedAt: '2026-01-01T07:00:00Z',
		});
		const groupAKey = groupKeyFor(runA);
		const groupBKey = groupKeyFor(runC);
		const { helper, selection } = setup({
			runs: [runA, runB, runC, runD],
			sortMode: 'manual',
		});
		expect(workflowRow(helper, 'workflow-band')?.isCollapsed).toBe(false);
		helper.toggle(groupBKey);
		helper.toggle(groupBKey);
		helper.toggle('workflow-band');
		expect(workflowRow(helper, 'workflow-band')?.isCollapsed).toBe(true);
		expect(workflowRow(helper, groupAKey)).toBeNull();

		selection.runId = 'run-a';
		helper.reconcile();
		expect(workflowRow(helper, 'workflow-band')?.isCollapsed).toBe(false);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRunRow(helper, 'run:run-a')?.selected).toBe(true);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(true);

		helper.toggle('workflow-band');
		expect(workflowRow(helper, 'workflow-band')?.isCollapsed).toBe(true);
		expect(workflowRow(helper, 'run:run-a')).toBeNull();
		helper.reconcile();
		expect(workflowRow(helper, 'workflow-band')?.isCollapsed).toBe(true);

		selection.runId = 'run-b';
		helper.reconcile();
		expect(workflowRow(helper, 'workflow-band')?.isCollapsed).toBe(false);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRunRow(helper, 'run:run-b')?.selected).toBe(true);
		expect(workflowRow(helper, groupBKey)?.isCollapsed).toBe(true);
	});

	it('keeps group expansion keys through transient stale reads and prunes only settled data', () => {
		const runA = scheduledRun('run-a');
		const runB = scheduledRun('run-b', { updatedAt: '2026-01-01T08:00:00Z' });
		const groupAKey = groupKeyFor(runA);
		const { helper, selection, workflows } = setup({ runs: [runA, runB], sortMode: 'recent' });
		helper.setFilter('workflows');
		selection.runId = 'run-a';
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);

		workflows.sidebar.stale = true;
		workflows.sidebar.loading = true;
		workflows.sidebar.failed = true;
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)).toBeNull();
		expect(workflowRunRow(helper, 'run:run-a')?.run.runId).toBe('run-a');
		expect(helper.filter).toBe('workflows');

		workflows.sidebar.snapshot = { revision: 2, runs: [runA, runB], hasMoreTerminal: false };
		workflows.sidebar.loading = false;
		workflows.sidebar.stale = false;
		workflows.sidebar.failed = false;
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRunRow(helper, 'run:run-a')?.selected).toBe(true);
		expect(helper.filter).toBe('workflows');

		helper.toggle(groupAKey);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
		workflows.sidebar.stale = true;
		helper.reconcile();
		workflows.sidebar.stale = false;
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);

		helper.toggle(groupAKey);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		selection.runId = null;
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		workflows.sidebar.snapshot = {
			revision: 3,
			runs: [runA, { ...runB, status: 'failed' }],
			hasMoreTerminal: false,
		};
		helper.reconcile();
		workflows.sidebar.snapshot = { revision: 4, runs: [runA, runB], hasMoreTerminal: false };
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
	});

	it('reveals nested group and run ancestors for a selected chat after explicit collapse', () => {
		const runA = linkedRun('run-a', ['chat-a', 'chat-c']);
		const runB = linkedRun('run-b', ['chat-b'], { updatedAt: '2026-01-01T08:00:00Z' });
		const groupAKey = groupKeyFor(runA);
		const chats = [chat('chat-a'), chat('chat-b'), chat('chat-c')];
		const { helper, selection } = setup({
			runs: [runA, runB],
			chats,
			sortMode: 'recent',
		});
		selection.chatId = 'chat-a';
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-a',
			),
		).toBe(true);

		helper.toggle('run:run-b');
		expect(workflowRow(helper, 'run:run-b')?.isCollapsed).toBe(false);
		helper.toggle('run:run-b');
		expect(workflowRow(helper, 'run:run-b')?.isCollapsed).toBe(true);
		helper.toggle('run:run-a');
		expect(workflowRow(helper, 'run:run-a')?.isCollapsed).toBe(true);
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-a',
			),
		).toBe(false);
		helper.toggle(groupAKey);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
		expect(workflowRow(helper, 'run:run-a')).toBeNull();

		selection.chatId = 'chat-c';
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-c',
			),
		).toBe(true);
		expect(workflowRow(helper, 'run:run-b')?.isCollapsed).toBe(true);
	});

	it('resolves selected run ancestors while workflow rows are not rendered', () => {
		const runA = scheduledRun('run-a');
		const runB = scheduledRun('run-b', { updatedAt: '2026-01-01T08:00:00Z' });
		const groupAKey = groupKeyFor(runA);
		const { helper, selection } = setup({ runs: [runA, runB], sortMode: 'recent' });
		helper.toggle(groupAKey);
		helper.toggle(groupAKey);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
		helper.setFilter('chats');
		expect(workflowRow(helper, groupAKey)).toBeNull();

		selection.runId = 'run-a';
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)).toBeNull();

		helper.setFilter('workflows');
		helper.reconcile();
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(workflowRunRow(helper, 'run:run-a')?.selected).toBe(true);
	});

	it('opens a run after a Chats round trip reselects its linked chat', () => {
		const runA = linkedRun('run-a', ['chat-a']);
		const { helper, selection } = setup({
			runs: [runA],
			chats: [chat('chat-a'), chat('chat-b')],
			sortMode: 'recent',
			filter: 'workflows',
		});
		selection.chatId = 'chat-a';
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		helper.toggle('run:run-a');
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(true);

		helper.setFilter('chats');
		helper.reconcile();
		selection.chatId = 'chat-b';
		helper.reconcile();
		selection.chatId = 'chat-a';
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')).toBeNull();

		helper.setFilter('workflows');
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-a',
			),
		).toBe(true);
	});

	it('opens a run when returning to Workflows after selecting its linked chat in the All band', () => {
		const runA = linkedRun('run-a', ['chat-a']);
		const { helper, selection } = setup({
			runs: [runA],
			chats: [chat('chat-a')],
			sortMode: 'manual',
		});
		helper.setFilter('workflows');
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(true);
		helper.toggle('run:run-a');
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		helper.toggle('run:run-a');
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(true);

		helper.setFilter('all');
		selection.chatId = 'chat-a';
		helper.reconcile();
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-a',
			),
		).toBe(true);

		helper.setFilter('workflows');
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-a',
			),
		).toBe(true);

		helper.toggle('run:run-a');
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(true);
	});

	it('opens newly confirmed ancestor keys once after late link confirmation', () => {
		const runA = linkedRun('run-a', ['chat-b']);
		const { helper, selection, workflows } = setup({
			runs: [runA],
			chats: [chat('chat-a'), chat('chat-b')],
			sortMode: 'recent',
			filter: 'workflows',
		});
		selection.chatId = 'chat-a';
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(true);
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-a',
			),
		).toBe(false);
		helper.toggle('run:run-a');
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		helper.toggle('run:run-a');
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(true);

		workflows.sidebar.snapshot = {
			revision: 2,
			runs: [linkedRun('run-a', ['chat-b', 'chat-a'])],
			hasMoreTerminal: false,
		};
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(false);
		expect(
			helper.projection.rowModel.rows.some(
				(row) => row.type === 'chat' && row.chat.id === 'chat-a',
			),
		).toBe(true);

		helper.toggle('run:run-a');
		helper.reconcile();
		expect(workflowRunRow(helper, 'run:run-a')?.isCollapsed).toBe(true);
	});

	it('resets expansion on sidebar generation changes and filter only on owner changes', () => {
		const runA = scheduledRun('run-a');
		const runB = scheduledRun('run-b', { updatedAt: '2026-01-01T08:00:00Z' });
		const groupAKey = groupKeyFor(runA);
		const { helper, workflows } = setup({ runs: [runA, runB], sortMode: 'recent' });
		helper.setFilter('workflows');
		helper.toggle(groupAKey);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		expect(helper.filter).toBe('workflows');

		workflows.sidebar.generation += 1;
		helper.reconcile();
		expect(helper.filter).toBe('workflows');
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);

		helper.toggle(groupAKey);
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(false);
		workflows.sidebar.ownerGeneration += 1;
		workflows.sidebar.generation += 1;
		helper.reconcile();
		expect(helper.filter).toBe('all');
		expect(workflowRow(helper, groupAKey)?.isCollapsed).toBe(true);
	});
});
