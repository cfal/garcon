import { describe, expect, it } from 'vitest';
import {
	mountedElementForScrollTarget,
	sidebarScrollTargetForChat,
} from '../sidebar-chat-list-dom';
import {
	sidebarProjectKey,
	sidebarGroupCollapseKey,
	buildSidebarRowModel,
} from '../../../sidebar/display/sidebar-row-model';
import {
	type SidebarVirtualRow,
	type SidebarVirtualWorkflowBandRow,
	type SidebarVirtualWorkflowGroupRow,
	type SidebarVirtualWorkflowRunRow,
} from '../../../sidebar/display/sidebar-virtual-chat-list';
import { chat, delegated, projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import type { WorkflowSidebarRun } from '$shared/workflow-types';

function sidebarRun(runId: string): WorkflowSidebarRun {
	return {
		runId,
		name: `Run ${runId}`,
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2027-01-01T09:00:00Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
	};
}

function workflowRunRow(
	runId: string,
	options: { isCollapsed?: boolean; contains?: readonly string[] } = {},
): SidebarVirtualWorkflowRunRow {
	const owned = new Set(options.contains ?? []);
	return {
		type: 'workflow-run',
		key: `run:${runId}`,
		depth: 0,
		run: sidebarRun(runId),
		isCollapsed: options.isCollapsed ?? false,
		collapsible: true,
		containsChat: (chatId) => owned.has(chatId),
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
	};
}

function workflowGroupRow(
	identity: string,
	options: { isCollapsed?: boolean; contains?: readonly string[] } = {},
): SidebarVirtualWorkflowGroupRow {
	const owned = new Set(options.contains ?? []);
	return {
		type: 'workflow-group',
		key: `run-group:${identity}`,
		depth: 0,
		name: identity,
		count: 1,
		isCollapsed: options.isCollapsed ?? false,
		containsChat: (chatId) => owned.has(chatId),
		unread: 0,
		processing: 0,
		selected: false,
	};
}

function workflowBandRow(contains: readonly string[] = []): SidebarVirtualWorkflowBandRow {
	const owned = new Set(contains);
	return {
		type: 'workflow-band',
		key: 'workflow-band',
		depth: 0,
		count: 1,
		isCollapsed: true,
		containsChat: (chatId) => owned.has(chatId),
	};
}

describe('sidebar chat scroll targets', () => {
	it.each([
		['executor', 'executorCollapseKey'],
		['project', 'projectCollapseKey'],
		['activity', 'sectionKey'],
		['status', 'sectionKey'],
	] as const)('anchors a delegated descendant in a collapsed %s group', (field, targetKey) => {
		const input = projectionInput(
			[chat('root'), delegated('child', 'root'), delegated('grandchild', 'child')],
			{ groupingFields: [{ field, enabled: true }] },
		);
		const header = buildSidebarRowModel(input).rows[0];
		const { rows } = buildSidebarRowModel({
			...input,
			collapsedProjectKeys: new Set([header.key]),
		});
		expect(rows).toHaveLength(1);
		expect(sidebarScrollTargetForChat(rows, 'grandchild')).toEqual({
			index: 0,
			[targetKey]: header.key,
		});
		expect(sidebarScrollTargetForChat(rows, 'missing')).toBeNull();
	});

	it.each([false, true])(
		'anchors the closest visible collapsed ancestor with executor collapsed=%s',
		(isCollapsed) => {
			const rows: SidebarVirtualRow[] = [
				{
					type: 'executor-header',
					key: 'executor:worker',
					depth: 0,
					collapseKey: 'executor:worker',
					executorId: 'worker',
					count: 1,
					containsChat: (chatId) => chatId === 'hidden',
					isCollapsed,
				},
			];
			const sectionKey = sidebarGroupCollapseKey(null, [
				['executor', 'worker'],
				['activity', 'inactive'],
			]);
			if (!isCollapsed)
				rows.push({
					type: 'section-header',
					key: sectionKey,
					depth: 1,
					section: 'inactive',
					count: 1,
					containsChat: (chatId) => chatId === 'hidden',
					isCollapsed: true,
				});
			const target = sidebarScrollTargetForChat(rows, 'hidden');
			expect(target).toEqual(
				isCollapsed
					? { index: 0, executorCollapseKey: 'executor:worker' }
					: { index: 1, sectionKey },
			);
			const viewport = document.createElement('div');
			const executor = document.createElement('button');
			executor.dataset.sidebarExecutorCollapseKey = 'executor:worker';
			const section = document.createElement('button');
			section.dataset.sidebarSectionKey = sectionKey;
			viewport.append(executor, section);
			expect(target && mountedElementForScrollTarget(viewport, target)).toBe(
				isCollapsed ? executor : section,
			);
		},
	);

	it('anchors a collapsed inactive project instead of its duplicate active or section header', () => {
		const projectKey = sidebarProjectKey('/tmp/shared-project');
		const inactiveProjectCollapseKey = sidebarGroupCollapseKey(null, [
			['activity', 'inactive'],
			['project', projectKey],
		]);
		const rows: SidebarVirtualRow[] = [
			{
				type: 'project-header',
				key: `project:${projectKey}`,
				depth: 0,
				projectKey,
				collapseKey: projectKey,
				projectPath: '/tmp/shared-project',
				count: 1,
				containsChat: (chatId) => chatId === 'active-chat',
				isCollapsed: false,
			},
			{
				type: 'section-header',
				key: sidebarGroupCollapseKey(null, [['activity', 'inactive']]),
				depth: 0,
				section: 'inactive',
				count: 1,
				containsChat: (chatId) => chatId === 'inactive-chat',
				isCollapsed: false,
			},
			{
				type: 'project-header',
				key: `project:${inactiveProjectCollapseKey}`,
				depth: 0,
				projectKey,
				collapseKey: inactiveProjectCollapseKey,
				projectPath: '/tmp/shared-project',
				count: 1,
				containsChat: (chatId) => chatId === 'inactive-chat',
				isCollapsed: true,
			},
		];

		const target = sidebarScrollTargetForChat(rows, 'inactive-chat');
		expect(target).toEqual({ index: 2, projectCollapseKey: inactiveProjectCollapseKey });

		const viewport = document.createElement('div');
		const activeHeader = document.createElement('div');
		activeHeader.dataset.sidebarProjectCollapseKey = projectKey;
		const inactiveHeader = document.createElement('div');
		inactiveHeader.dataset.sidebarProjectCollapseKey = inactiveProjectCollapseKey;
		viewport.append(activeHeader, inactiveHeader);

		expect(target && mountedElementForScrollTarget(viewport, target)).toBe(inactiveHeader);
	});

	it('anchors a chat hidden under a collapsed workflow run or group before enclosing headers', () => {
		const projectHeader: SidebarVirtualRow = {
			type: 'project-header',
			key: 'project:/tmp/work',
			depth: 0,
			projectKey: 'project-key',
			collapseKey: 'project-collapse',
			projectPath: '/tmp/work',
			count: 1,
			containsChat: (chatId) => chatId === 'hidden',
			isCollapsed: true,
		};
		const runRow = workflowRunRow('run-a', { isCollapsed: true, contains: ['hidden'] });
		expect(sidebarScrollTargetForChat([projectHeader, runRow], 'hidden')).toEqual({
			index: 1,
			workflowKey: 'run:run-a',
		});
		const groupRow = workflowGroupRow('group-a', { isCollapsed: true, contains: ['hidden'] });
		expect(sidebarScrollTargetForChat([projectHeader, groupRow], 'hidden')).toEqual({
			index: 1,
			workflowKey: 'run-group:group-a',
		});
	});

	it('uses the closest collapsed workflow ancestor and ignores expanded rows and jump-only bands', () => {
		const expandedGroup = workflowGroupRow('group-a', { contains: ['hidden'] });
		const collapsedRun = workflowRunRow('run-a', { isCollapsed: true, contains: ['hidden'] });
		expect(sidebarScrollTargetForChat([expandedGroup, collapsedRun], 'hidden')).toEqual({
			index: 1,
			workflowKey: 'run:run-a',
		});
		expect(sidebarScrollTargetForChat([expandedGroup], 'hidden')).toBeNull();
		expect(sidebarScrollTargetForChat([workflowBandRow(['hidden'])], 'hidden')).toBeNull();
	});

	it('prefers a visible delegated branch over a collapsed workflow ancestor', () => {
		const input = projectionInput([chat('root'), delegated('child', 'root')], {
			collapsedProjectKeys: new Set(['delegation:root']),
		});
		const branchRows = buildSidebarRowModel(input).rows;
		const rows: SidebarVirtualRow[] = [
			workflowRunRow('run-a', { isCollapsed: true, contains: ['child'] }),
			...branchRows,
		];
		expect(sidebarScrollTargetForChat(rows, 'child')).toEqual({ index: 1, chatId: 'root' });
	});

	it('keeps a visible chat target ahead of its collapsed workflow ancestor', () => {
		const [visibleChat] = buildSidebarRowModel(projectionInput([chat('visible')])).rows;
		const rows: SidebarVirtualRow[] = [
			workflowRunRow('run-a', { isCollapsed: true, contains: ['visible'] }),
			visibleChat,
		];
		expect(sidebarScrollTargetForChat(rows, 'visible')).toEqual({ index: 1, chatId: 'visible' });
	});

	it('mounts a collapsed workflow row by its workflow key', () => {
		const viewport = document.createElement('div');
		const other = document.createElement('div');
		other.dataset.sidebarWorkflowKey = 'run:other';
		const run = document.createElement('div');
		run.dataset.sidebarWorkflowKey = 'run:run-a';
		viewport.append(other, run);
		expect(mountedElementForScrollTarget(viewport, { index: 0, workflowKey: 'run:run-a' })).toBe(
			run,
		);
	});

	it('resolves a chat target even when a workflow row reuses the same raw key', () => {
		const viewport = document.createElement('div');
		const workflowRow = document.createElement('div');
		workflowRow.dataset.sidebarWorkflowKey = 'run:same';
		workflowRow.dataset.sidebarVirtualRow = 'run:same';
		const chatRow = document.createElement('div');
		chatRow.dataset.sidebarVirtualRow = 'run:same';
		viewport.append(workflowRow, chatRow);
		expect(mountedElementForScrollTarget(viewport, { index: 1, chatId: 'run:same' })).toBe(
			chatRow,
		);
	});
});
