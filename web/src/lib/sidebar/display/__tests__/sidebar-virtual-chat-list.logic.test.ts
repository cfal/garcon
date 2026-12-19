import { describe, expect, it } from 'vitest';
import type { VirtualItem } from '$lib/virt/virtual-list-types';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { buildSidebarRowModel } from '../sidebar-row-model';
import {
	COMPACT_CHAT_ROW_HEIGHT,
	DESKTOP_CHAT_ROW_HEIGHT,
	SIDEBAR_WORKFLOW_BAND_KEY,
	SIDEBAR_WORKFLOW_GROUP_KEY_PREFIX,
	SIDEBAR_WORKFLOW_RUN_KEY_PREFIX,
	SINGLE_LINE_CHAT_ROW_HEIGHT,
	WORKFLOW_BAND_ROW_HEIGHT,
	WORKFLOW_GROUP_ROW_HEIGHT,
	WORKFLOW_RUN_ROW_HEIGHT,
	computeSidebarSeparatorItems,
	estimateSidebarVirtualRowSize,
	showsSidebarTreeGuides,
	sidebarDisplayRows,
	sidebarTreeInset,
	sidebarWorkflowGroupKey,
	sidebarWorkflowRunKey,
	type SidebarVirtualRow,
	type SidebarVirtualChatRow,
	type SidebarVirtualWorkflowBandRow,
	type SidebarVirtualWorkflowGroupRow,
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
	};
}

function workflowRunRow(
	overrides: Partial<SidebarVirtualWorkflowRunRow> = {},
): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		key: sidebarWorkflowRunKey('run-1'),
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

function workflowGroupRow(
	overrides: Partial<SidebarVirtualWorkflowGroupRow> = {},
): SidebarVirtualWorkflowGroupRow {
	return {
		type: 'workflow-group',
		key: sidebarWorkflowGroupKey('["definition","schedule","schedule-1"]'),
		depth: 0,
		name: 'Routine runs',
		count: 2,
		isCollapsed: false,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		...overrides,
	};
}

function workflowBandRow(
	overrides: Partial<SidebarVirtualWorkflowBandRow> = {},
): SidebarVirtualWorkflowBandRow {
	return {
		type: 'workflow-band',
		key: SIDEBAR_WORKFLOW_BAND_KEY,
		depth: 0,
		count: 3,
		isCollapsed: false,
		containsChat: () => false,
		...overrides,
	};
}

describe('workflow sidebar row keys', () => {
	it('uses typed prefixes that cannot collide with chat row keys', () => {
		expect(SIDEBAR_WORKFLOW_RUN_KEY_PREFIX).toBe('run:');
		expect(SIDEBAR_WORKFLOW_GROUP_KEY_PREFIX).toBe('run-group:');
		expect(SIDEBAR_WORKFLOW_BAND_KEY).toBe('workflow-band');
		expect(sidebarWorkflowRunKey('shared-id')).toBe('run:shared-id');
		expect(sidebarWorkflowGroupKey('stable-identity')).toBe('run-group:stable-identity');
		expect(sidebarWorkflowRunKey('shared-id')).not.toBe('chat:shared-id');
		expect(sidebarWorkflowRunKey('run-1')).not.toBe(sidebarWorkflowGroupKey('run-1'));
	});
});

describe('workflow sidebar row estimates', () => {
	it('exports the single-line run base height', () => {
		expect(WORKFLOW_RUN_ROW_HEIGHT).toBe(SINGLE_LINE_CHAT_ROW_HEIGHT);
		expect(WORKFLOW_GROUP_ROW_HEIGHT).toBe(32);
		expect(WORKFLOW_BAND_ROW_HEIGHT).toBe(28);
	});

	it.each([
		['single-line', SINGLE_LINE_CHAT_ROW_HEIGHT],
		['compact', COMPACT_CHAT_ROW_HEIGHT],
		['detailed', DESKTOP_CHAT_ROW_HEIGHT],
	] as const)('estimates workflow run rows like chat rows in %s layout', (layout, height) => {
		const row = workflowRunRow();
		expect(estimateSidebarVirtualRowSize(row, layout, false, 1)).toBe(height);
		expect(estimateSidebarVirtualRowSize(row, layout, true, 1)).toBe(height);
		expect(estimateSidebarVirtualRowSize(row, layout, false, 1.25)).toBe(Math.ceil(height * 1.25));
		expect(estimateSidebarVirtualRowSize(row, layout, false, 0.5)).toBe(height);
	});

	it.each(['single-line', 'compact', 'detailed'] as const)(
		'keeps workflow group and band estimates fixed in %s layout',
		(layout) => {
			expect(estimateSidebarVirtualRowSize(workflowGroupRow(), layout, true, 2)).toBe(
				WORKFLOW_GROUP_ROW_HEIGHT,
			);
			expect(estimateSidebarVirtualRowSize(workflowBandRow(), layout, true, 2)).toBe(
				WORKFLOW_BAND_ROW_HEIGHT,
			);
		},
	);

	it('keeps the undefined row fallback and chat path line unchanged', () => {
		expect(estimateSidebarVirtualRowSize(undefined, 'single-line', false, 1)).toBe(
			SINGLE_LINE_CHAT_ROW_HEIGHT,
		);
		expect(estimateSidebarVirtualRowSize(undefined, 'compact', false, 1)).toBe(
			COMPACT_CHAT_ROW_HEIGHT,
		);
		expect(estimateSidebarVirtualRowSize(undefined, 'detailed', false, 1)).toBe(
			DESKTOP_CHAT_ROW_HEIGHT,
		);
		const [row] = buildSidebarRowModel(projectionInput([chat('root')])).rows;
		expect(estimateSidebarVirtualRowSize(row, 'detailed', true, 1)).toBe(
			DESKTOP_CHAT_ROW_HEIGHT + 18,
		);
	});
});

describe('workflow sidebar tree insets', () => {
	it('insets root workflow rows like root chat items', () => {
		expect(sidebarTreeInset(workflowRunRow())).toBe(12);
		expect(sidebarTreeInset(workflowGroupRow())).toBe(12);
		expect(sidebarTreeInset(workflowBandRow())).toBe(12);
	});

	it('steps each nested workflow level by one rail step', () => {
		const run = workflowRunRow({
			depth: 1,
			tree: { parentDepth: 0, delegationDepth: 1, isLastChild: false, continuations: null },
		});
		expect(sidebarTreeInset(run, 0)).toBe(12);
		expect(sidebarTreeInset(run)).toBe(24);
		const group = workflowGroupRow({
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
		expect(sidebarTreeInset(row, 1)).toBe(6);
		expect(sidebarTreeInset(row)).toBe(18);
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
			key: sidebarWorkflowRunKey('run-2'),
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
	it('emits separators only for chat rows while workflow rows stay in the list', () => {
		const chats = buildSidebarRowModel(projectionInput([chat('root'), chat('other')])).rows;
		const rows: SidebarVirtualRow[] = [
			workflowBandRow(),
			workflowRunRow(),
			workflowGroupRow(),
			...chats,
		];
		const virtualItems: VirtualItem[] = rows.map((row, index) => ({
			key: row.key,
			index,
			start: index * 62,
			size: 62,
			end: (index + 1) * 62,
		}));
		const separators = computeSidebarSeparatorItems(virtualItems, rows, 1, 1);
		expect(separators.map((separator) => separator.key)).toEqual(chats.map((row) => row.key));
		expect(separators[0]).toMatchObject({ left: 12, height: 1 });
		expect(separators[0].top).toBe(3 * 62 + 61);
		expect(separators[1].top).toBe(4 * 62 + 61);
	});
});
