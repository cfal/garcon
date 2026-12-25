import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { archiveWorkflowRun, deleteWorkflowRun } from '$lib/api/workflows';
import { afterEach, expect, it, vi } from 'vitest';
import { createWorkflowRunSearchMatcher } from '$lib/sidebar/search/workflow-run-search';
import { chat, projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { buildSidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
import {
	buildSidebarWorkflowRows,
	sidebarEntries,
} from '$lib/sidebar/display/sidebar-workflow-rows';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import SidebarHost from './SidebarHost.svelte';

vi.mock('$lib/api/workflows', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/workflows')>()),
	archiveWorkflowRun: vi.fn(),
	deleteWorkflowRun: vi.fn(),
}));

afterEach(() => {
	cleanup();
	vi.mocked(archiveWorkflowRun).mockReset();
	vi.mocked(deleteWorkflowRun).mockReset();
});

const headId = '1700000000000004';
const runId = '1700000000000001';
const child = '1700000000000002';
const descendant = '1700000000000003';
const action = 'Delete';

function run(id: string, ownedChatIds: string[]): WorkflowSidebarRun {
	return {
		runId: id,
		name: id === headId ? 'Recent' : 'Release',
		status: id === headId ? 'running' : 'completed',
		origin: { kind: 'manual' },
		definitionId: 'release',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 1,
		attention: {
			running: id === headId ? 1 : 0,
			awaitingDecision: 0,
			failed: 0,
			unknown: 0,
			budgetLimited: 0,
		},
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: id === headId ? [] : [child],
		ownedChatIds,
		isArchived: false,
		isPinned: false,
	};
}

async function openBranch() {
	await fireEvent.click(await screen.findByRole('button', { name: 'Actions for Release' }));
	await fireEvent.click(await screen.findByRole('menuitem', { name: action }));
	return screen.findByRole('button', { name: action });
}

function expectList(ids: string[]) {
	const list = screen.getByRole('list', { name: `Chats to delete (${ids.length})` });
	expect(within(list).getAllByRole('listitem')).toHaveLength(ids.length);
	for (const id of ids) expect(within(list).getByText(id)).toBeTruthy();
}

function renderRoster(initialRuns: WorkflowSidebarRun[]) {
	const controls: SidebarWorkflowControls = {
		runs: initialRuns,
		runsAvailable: true,
		toggle: vi.fn(),
		openRun: vi.fn(),
		openChat: vi.fn(),
		refresh: vi.fn(),
		chatTitle: (id: string) => 'Chat ' + id,
	};
	const props = (runs: WorkflowSidebarRun[], runsAvailable: boolean) => {
		const entries = sidebarEntries(
			[],
			runs,
			runs.map((candidate) => candidate.runId),
			'',
		);
		const { rowModel } = buildSidebarChatListProjection(
			projectionInput(entries.allChats, { groupingFields: [] }),
		);
		return {
			chats: [],
			autoLoadSavedSearches: false,
			workflowControls: { ...controls, runs, runsAvailable },
			projection: { rowModel: buildSidebarWorkflowRows(rowModel, null) },
		};
	};
	const view = render(SidebarHost, { props: props(initialRuns, true) });
	return {
		update: (runs: WorkflowSidebarRun[], runsAvailable = true) =>
			view.rerender(props(runs, runsAvailable)),
	};
}

it.each(['awaiting-decision', 'needs-attention', 'failed'] as const)(
	'keeps a nested %s run visible under the default idle filter and out of sibling moves',
	(status) => {
		const parent = '1700000000000000';
		const started: WorkflowSidebarRun = {
			...run(runId, []),
			childChatIds: [],
			status,
			origin: { kind: 'chat', chatId: parent },
			parentChatId: parent,
			isPinned: true,
		};
		const sibling = { ...chat(child), parentChatId: parent, isPinned: true, isProcessing: true };
		const entries = sidebarEntries([chat(parent), sibling], [started], [parent, child, runId], '');
		const { rowModel } = buildSidebarChatListProjection(
			projectionInput(entries.allChats, { groupingFields: [], hideIdleDelegatedChats: true }),
		);
		expect(rowModel.rows.some((row) => row.key === `run:${runId}`)).toBe(true);
		expect(rowModel.rows.find((row) => row.key === `chat:${child}`)).toMatchObject({
			reorderScopeIds: [child],
		});
	},
);

it('keeps the pinned run and its branch together as the parent leaves and returns', async () => {
	const parent = '1700000000000000';
	const started: WorkflowSidebarRun = {
		...run(runId, [child]),
		origin: { kind: 'chat', chatId: parent },
		parentChatId: parent,
		isPinned: true,
	};
	const query = `parent:${parent} workflow:release`;
	expect(createWorkflowRunSearchMatcher(query)(started)).toBe(true);
	expect(createWorkflowRunSearchMatcher(query)({ ...started, parentChatId: undefined })).toBe(
		false,
	);
	const props = (parents: ReturnType<typeof chat>[], collapsed = false, filter = '') => {
		const chats = [...parents, chat(child), chat(descendant)];
		const runs = [started];
		const entries = sidebarEntries(chats, runs, [runId, descendant, parent, child], filter);
		expect(entries.allChats.find((item) => item.id === child)?.parentChatId).toBe(runId);
		const { rowModel } = buildSidebarChatListProjection(
			projectionInput(entries.allChats, {
				groupingFields: [],
				separateArchivedBranches: true,
				matchingChatIds: entries.matchingChatIds,
				collapsedProjectKeys: new Set(collapsed ? [`delegation:${runId}`] : []),
			}),
		);
		expect(rowModel.rows.find((row) => row.key === `run:${runId}`)).toMatchObject({
			reorderScopeIds: [],
		});
		return {
			chats,
			sidebarChatItemLayout: 'single-line' as const,
			sidebarNestDelegatedChats: true,
			autoLoadSavedSearches: false,
			workflowControls: {
				runs,
				runsAvailable: true,
				toggle: vi.fn(),
				openRun: vi.fn(),
				openChat: vi.fn(),
				refresh: vi.fn(),
				chatTitle: (id: string) => id,
			},
			projection: { rowModel: buildSidebarWorkflowRows(rowModel, null) },
		};
	};
	const rows = () =>
		Array.from(
			document.querySelectorAll<HTMLElement>('[data-sidebar-virtual-row]'),
			({ dataset }) => [dataset.sidebarVirtualRow, Number(dataset.sidebarRowDepth)],
		);
	const parents = [chat(parent)];
	const view = render(SidebarHost, { props: props(parents) });
	const nested = [
		[descendant, 0],
		[parent, 0],
		[runId, 1],
		[child, 2],
	];
	await waitFor(() => expect(rows()).toEqual(nested));
	await view.rerender(props([chat(parent, { isArchived: true })]));
	await waitFor(() => expect(rows()).toEqual(nested));
	await view.rerender(props([], true));
	await waitFor(() =>
		expect(rows()).toEqual([
			[runId, 0],
			[descendant, 0],
		]),
	);
	await view.rerender(props([]));
	await waitFor(() =>
		expect(rows()).toEqual([
			[runId, 0],
			[child, 1],
			[descendant, 0],
		]),
	);
	await view.rerender(props(parents, true, query));
	await waitFor(() =>
		expect(rows()).toEqual([
			[parent, 0],
			[runId, 1],
		]),
	);
	await view.rerender(props(parents));
	await waitFor(() => expect(rows()).toEqual(nested));
});

it('disables deletion when the accepted roster changes ownership', async () => {
	const { update } = renderRoster([run(runId, [child])]);
	const confirm = await openBranch();
	expect(confirm.hasAttribute('disabled')).toBe(false);
	expectList([child]);

	await update([run(runId, [child, descendant])]);

	expect(confirm.hasAttribute('disabled')).toBe(true);
	expect(screen.getByRole('alert').textContent).toContain('review the new list');
	expectList([child]);
	await fireEvent.click(confirm);
	expect(deleteWorkflowRun).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	const next = await openBranch();
	expect(next.hasAttribute('disabled')).toBe(false);
	expectList([child, descendant]);
});

it('blocks a confirmation when its run leaves the accepted roster', async () => {
	const { update } = renderRoster([run(runId, [child])]);
	const confirm = await openBranch();
	await update([]);
	expect(confirm.hasAttribute('disabled')).toBe(true);
	await fireEvent.click(confirm);
	expect(deleteWorkflowRun).not.toHaveBeenCalled();
	expect(screen.getByRole('button', { name: action })).toBe(confirm);
});

it('enables deletion again when runs return with the same owned chats', async () => {
	const { update } = renderRoster([run(runId, [child])]);
	const confirm = await openBranch();
	expect(confirm.hasAttribute('disabled')).toBe(false);

	await update([], false);
	expect(confirm.hasAttribute('disabled')).toBe(true);
	expect(screen.queryByRole('alert')).toBeNull();

	await update([run(runId, [child])]);
	expect(confirm.hasAttribute('disabled')).toBe(false);
	expect(screen.queryByRole('alert')).toBeNull();
	await fireEvent.click(confirm);
	await waitFor(() =>
		expect(deleteWorkflowRun).toHaveBeenCalledWith(expect.objectContaining({ runId })),
	);
});

it('blocks deletion again when runs return with a changed owned set', async () => {
	const { update } = renderRoster([run(runId, [child])]);
	const confirm = await openBranch();

	await update([], false);
	expect(confirm.hasAttribute('disabled')).toBe(true);
	expect(screen.queryByRole('alert')).toBeNull();

	await update([run(runId, [child, descendant])]);
	expect(confirm.hasAttribute('disabled')).toBe(true);
	expect(screen.getByRole('alert').textContent).toContain('review the new list');
	await fireEvent.click(confirm);
	expect(deleteWorkflowRun).not.toHaveBeenCalled();
});

it('keeps Archive enabled when the target run ownership changes', async () => {
	const { update } = renderRoster([run(headId, []), run(runId, [child])]);
	await fireEvent.click(screen.getByRole('button', { name: 'Actions for Release' }));
	await fireEvent.click(await screen.findByRole('menuitem', { name: 'Archive' }));
	await update([run(headId, []), run(runId, [child, descendant])]);
	const confirm = await screen.findByRole('button', { name: 'Archive' });
	expect(confirm.hasAttribute('disabled')).toBe(false);
	await fireEvent.click(confirm);
	await waitFor(() =>
		expect(archiveWorkflowRun).toHaveBeenCalledWith(expect.objectContaining({ runId })),
	);
});
