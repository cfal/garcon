import { sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { describe, expect, it } from 'vitest';
import type { VirtualItem } from '$lib/virt/virtual-list-types';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { buildSidebarRowModel } from '../sidebar-row-model';
import {
	COMPACT_CHAT_ROW_HEIGHT,
	DESKTOP_CHAT_ROW_HEIGHT,
	SINGLE_LINE_CHAT_ROW_HEIGHT,
	computeSidebarSeparatorItems,
	estimateSidebarVirtualRowSize,
	showsSidebarTreeGuides,
	sidebarDisplayRows,
	sidebarTreeInset,
	type SidebarVirtualRow,
	type SidebarVirtualChatRow,
	type SidebarVirtualWorkflowRunRow,
} from '../sidebar-virtual-chat-list';
import { chat, projectionInput } from './sidebar-fixtures';

function workflowRun(id = 'run-1'): WorkflowSidebarRun {
	return {
		runId: id,
		name: id,
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-02-01T11:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
	};
}

function workflowRunRow(
	overrides: Partial<SidebarVirtualWorkflowRunRow> = {},
): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		sortable: sortableRun(workflowRun()),
		key: 'run:run-1',
		depth: 0,
		run: workflowRun(),
		isCollapsed: false,
		collapsible: false,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
		...overrides,
	};
}

describe('workflow sidebar row estimates', () => {
	it.each([
		['single-line', SINGLE_LINE_CHAT_ROW_HEIGHT],
		['compact', COMPACT_CHAT_ROW_HEIGHT],
		['detailed', DESKTOP_CHAT_ROW_HEIGHT],
	] as const)('estimates workflow run rows like chat rows in %s layout', (layout, height) => {
		const row = workflowRunRow();
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: layout,
				showProjectPath: false,
				chatFontScale: 1,
			}),
		).toBe(height);
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: layout,
				showProjectPath: true,
				chatFontScale: 1,
			}),
		).toBe(height + 18);
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: layout,
				showProjectPath: false,
				chatFontScale: 1.25,
			}),
		).toBe(Math.ceil(height * 1.25));
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: layout,
				showProjectPath: false,
				chatFontScale: 0.5,
			}),
		).toBe(height);
	});

	it('keeps the undefined row fallback and chat path line unchanged', () => {
		expect(
			estimateSidebarVirtualRowSize(undefined, {
				chatItemLayout: 'single-line',
				showProjectPath: false,
				chatFontScale: 1,
			}),
		).toBe(SINGLE_LINE_CHAT_ROW_HEIGHT);
		expect(
			estimateSidebarVirtualRowSize(undefined, {
				chatItemLayout: 'compact',
				showProjectPath: false,
				chatFontScale: 1,
			}),
		).toBe(COMPACT_CHAT_ROW_HEIGHT);
		expect(
			estimateSidebarVirtualRowSize(undefined, {
				chatItemLayout: 'detailed',
				showProjectPath: false,
				chatFontScale: 1,
			}),
		).toBe(DESKTOP_CHAT_ROW_HEIGHT);
		const [row] = buildSidebarRowModel(projectionInput([chat('root')])).rows;
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: 'detailed',
				showProjectPath: true,
				chatFontScale: 1,
			}),
		).toBe(DESKTOP_CHAT_ROW_HEIGHT + 18);
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: 'single-line',
				showProjectPath: false,
				chatFontScale: 1,
				uiScale: 0.85,
				densityScale: 1,
			}),
		).toBe(Math.ceil(SINGLE_LINE_CHAT_ROW_HEIGHT * 0.85));
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: 'detailed',
				showProjectPath: false,
				chatFontScale: 1,
				uiScale: 1.25,
				densityScale: 1,
			}),
		).toBe(Math.ceil(DESKTOP_CHAT_ROW_HEIGHT * 1.25));
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: 'detailed',
				showProjectPath: true,
				chatFontScale: 1,
				uiScale: 1,
				densityScale: 0.85,
			}),
		).toBe(93);
		expect(
			estimateSidebarVirtualRowSize(row, {
				chatItemLayout: 'detailed',
				showProjectPath: true,
				chatFontScale: 1,
				uiScale: 0.85,
				densityScale: 0.85,
			}),
		).toBe(79);
	});
});

describe('workflow sidebar tree insets', () => {
	it('insets root workflow rows like root chat items', () => {
		expect(sidebarTreeInset(workflowRunRow())).toBe(12);
	});

	it('steps each nested workflow level by one rail step', () => {
		const run = workflowRunRow({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1, isLastChild: false, continuations: null },
		});
		expect(sidebarTreeInset(run, 0)).toBe(12);
		expect(sidebarTreeInset(run)).toBe(24);
		const group = workflowRunRow({
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 2, isLastChild: true, continuations: null },
		});
		expect(sidebarTreeInset(group, 1)).toBe(24);
		expect(sidebarTreeInset(group)).toBe(36);
	});

	it('keeps group-header insets for workflow rows inside a delegated branch', () => {
		const row = workflowRunRow({
			depth: 2,
			tree: {
				parentDepth: 1,
				delegationDepth: 1,
				isLastChild: true,
				continuations: { depth: 0, outer: null },
			},
		});
		expect(sidebarTreeInset(row, 0)).toBe(12);
		expect(sidebarTreeInset(row, 1)).toBe(12);
		expect(sidebarTreeInset(row)).toBe(24);
	});

	it('keeps chat-only delegated insets unchanged', () => {
		const model = buildSidebarRowModel(
			projectionInput([chat('root'), chat('child', { parentChatId: 'root' })]),
		);
		const child = model.rows.find((row) => row.key === 'chat:child')!;
		expect(sidebarTreeInset(child, 0)).toBe(12);
		expect(sidebarTreeInset(child)).toBe(24);
	});

	it('aligns a chat child under a root workflow row with the workflow row inset', () => {
		const base = buildSidebarRowModel(projectionInput([chat('root')])).rows.find(
			(row) => row.type === 'chat',
		);
		if (base?.type !== 'chat') throw new Error('Expected a chat row');
		const child: SidebarVirtualChatRow = {
			...base,
			key: 'chat:child',
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1, isLastChild: true, continuations: null },
		};
		expect(sidebarTreeInset(workflowRunRow())).toBe(12);
		expect(sidebarTreeInset(child, 0)).toBe(12);
		expect(sidebarTreeInset(child)).toBe(24);
	});

	it('shows workflow guides only for single-line rows carrying a tree', () => {
		const withTree = workflowRunRow({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1, isLastChild: true, continuations: null },
		});
		expect(showsSidebarTreeGuides(withTree, 'single-line')).toBe(true);
		expect(showsSidebarTreeGuides(withTree, 'compact')).toBe(false);
		expect(showsSidebarTreeGuides(workflowRunRow(), 'single-line')).toBe(false);
	});
});

describe('workflow sidebar display projection', () => {
	it('flattens workflow tree delegation in compact layouts without mutating input', () => {
		const root = workflowRunRow();
		const nested = workflowRunRow({
			key: 'run:run-2',
			depth: 2,
			tree: { parentDepth: 1, delegationDepth: 1, isLastChild: true, continuations: null },
		});
		const rows: SidebarVirtualRow[] = [root, nested];
		expect(sidebarDisplayRows(rows, 'single-line')).toBe(rows);
		const compact = sidebarDisplayRows(rows, 'compact');
		expect(compact.map((row) => row.depth)).toEqual([0, 1]);
		expect(compact[1]).toMatchObject({ type: 'workflow-run', key: nested.key });
		expect(compact[1]).not.toBe(nested);
		expect(rows[1].depth).toBe(2);
	});
});

describe('workflow sidebar separators', () => {
	it('emits separators for chats and runs', () => {
		const chats = buildSidebarRowModel(projectionInput([chat('root'), chat('other')])).rows;
		const rows: SidebarVirtualRow[] = [workflowRunRow(), ...chats];
		const virtualItems: VirtualItem[] = rows.map((row, index) => ({
			key: row.key,
			index,
			start: index * 62,
			size: 62,
			end: (index + 1) * 62,
		}));
		const separators = computeSidebarSeparatorItems(virtualItems, rows, 1, 1);
		expect(separators.map((separator) => separator.key)).toEqual(rows.map((row) => row.key));
		expect(separators[0]).toMatchObject({ left: 12, height: 1 });
		expect(separators[0].top).toBe(61);
		expect(separators[1].top).toBe(62 + 61);
	});
});
