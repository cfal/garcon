import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { formatScheduledInstant } from '$lib/scheduling/local-schedule';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { stopWorkflowRun } from '$lib/api/workflows';
import type { ExecutorSnapshot } from '$shared/executors';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import SidebarRunDetailsHost from './SidebarRunDetailsHost.svelte';

const { copyToClipboard } = vi.hoisted(() => ({ copyToClipboard: vi.fn() }));

vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard }));
vi.mock('$lib/api/workflows', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/workflows')>()),
	stopWorkflowRun: vi.fn(),
	archiveWorkflowRun: vi.fn(),
	deleteWorkflowRun: vi.fn(),
}));

const runId = '1700000000000001';

function makeRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId,
		name: 'Release check',
		status: 'running',
		origin: { kind: 'manual' },
		definitionId: 'release-check',
		updatedAt: '2025-01-01T00:00:00.000Z',
		journalVersion: 3,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace/release',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

function makeControls(
	runs: WorkflowSidebarRun[],
	overrides: Partial<SidebarWorkflowControls> = {},
): SidebarWorkflowControls {
	return {
		runs,
		toggle: vi.fn(),
		openRun: vi.fn(),
		openChat: vi.fn(),
		chatTitle: () => '',
		refresh: vi.fn(),
		...overrides,
	};
}

function makeRow(run: WorkflowSidebarRun): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		sortable: sortableRun(run),
		key: `run:${run.runId}`,
		depth: 0,
		run,
		isCollapsed: false,
		collapsible: false,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
	};
}

function renderHost(
	run: WorkflowSidebarRun,
	options: {
		isMobile?: boolean;
		controls?: SidebarWorkflowControls;
		executors?: readonly ExecutorSnapshot[];
	} = {},
) {
	return render(SidebarRunDetailsHost, {
		row: makeRow(run),
		controls: options.controls ?? makeControls([run]),
		isMobile: options.isMobile ?? false,
		executors: options.executors,
		onMoveUp: () => {},
		onMoveDown: () => {},
	});
}

async function openMenu(view: ReturnType<typeof renderHost>) {
	const trigger = view.container.querySelector<HTMLElement>(`[data-sidebar-run-menu="${runId}"]`);
	if (!trigger) throw new Error('Expected the run menu trigger');
	await fireEvent.click(trigger);
	return trigger;
}

async function openDetails(
	run: WorkflowSidebarRun,
	options: Parameters<typeof renderHost>[1] = {},
) {
	const controls = options.controls ?? makeControls([run]);
	const view = renderHost(run, { ...options, controls });
	const trigger = await openMenu(view);
	await fireEvent.click(await screen.findByRole('menuitem', { name: 'Details' }));
	const dialog = await screen.findByRole('dialog');
	return { view, controls, trigger, dialog };
}

function factLabels(dialog: HTMLElement): (string | null)[] {
	return Array.from(dialog.querySelectorAll('dl dt')).map(
		(element) => element.textContent?.trim() ?? null,
	);
}

function factValues(dialog: HTMLElement): (string | null)[] {
	return Array.from(dialog.querySelectorAll('dl dd')).map(
		(element) => element.textContent?.trim() ?? null,
	);
}

afterEach(() => {
	cleanup();
	vi.clearAllMocks();
});

describe('SidebarRunDetailsDialog', () => {
	it.each([false, true])(
		'lists Details between the move actions and Stop (mobile %s)',
		async (isMobile) => {
			const run = makeRun();
			const view = renderHost(run, { isMobile });
			await openMenu(view);
			const items = await screen.findAllByRole('menuitem');
			expect(items.map((item) => item.textContent?.trim())).toEqual([
				'Pin',
				'Move up',
				'Move down',
				'Details',
				'Stop',
			]);
			expect(items[3]?.getAttribute('data-sidebar-run-details-action')).toBe(runId);
		},
	);

	it.each([false, true])(
		'opens a read-only dialog from the menu without a request (mobile %s)',
		async (isMobile) => {
			const fetchSpy = vi.spyOn(globalThis, 'fetch');
			const run = makeRun();
			const { dialog, controls } = await openDetails(run, { isMobile });

			expect(screen.getByRole('dialog', { name: 'Release check' })).toBe(dialog);
			expect(dialog.getAttribute('data-sidebar-run-details')).toBe(runId);
			const idField = dialog.querySelector(`[data-sidebar-run-details-id="${runId}"]`);
			expect(idField).not.toBeNull();
			expect(
				within(idField as HTMLElement).getByRole('region', { name: 'Run ID' }).textContent,
			).toBe(runId);
			expect(within(dialog).getAllByText(runId)).toHaveLength(1);
			expect(within(dialog).getByRole('region', { name: 'Definition ID' }).textContent).toBe(
				'release-check',
			);
			expect(within(dialog).getByRole('region', { name: 'Project path' }).textContent).toBe(
				'/workspace/release',
			);
			expect(factLabels(dialog)).toEqual([
				'Status',
				'Origin',
				'Executor',
				'Last updated',
				'Linked chats',
			]);
			expect(factValues(dialog)).toEqual([
				'Running',
				'Manual',
				'Local',
				formatScheduledInstant(run.updatedAt),
				'0',
			]);
			expect(within(dialog).queryAllByRole('textbox')).toHaveLength(0);
			expect(within(dialog).queryByRole('list', { name: /Owned chats/ })).toBeNull();
			expect(dialog.textContent).not.toContain('Attempts');
			expect(fetchSpy).not.toHaveBeenCalled();
			expect(controls.openRun).not.toHaveBeenCalled();
			expect(controls.refresh).not.toHaveBeenCalled();
		},
	);

	it('copies identifiers from the field actions', async () => {
		copyToClipboard.mockResolvedValue(true);
		const run = makeRun();
		const { dialog } = await openDetails(run);
		const field = dialog.querySelector(`[data-sidebar-run-details-id="${runId}"]`) as HTMLElement;

		await fireEvent.click(within(field).getByRole('button', { name: 'Copy to clipboard' }));

		await waitFor(() =>
			expect(copyToClipboard).toHaveBeenCalledWith(runId, expect.anything(), expect.any(Function)),
		);
	});

	it('offers Details on archived runs and marks pinned and archived state', async () => {
		const run = makeRun({ status: 'completed', isArchived: true, isPinned: true });
		const { dialog } = await openDetails(run);

		expect(factValues(dialog)[0]).toBe('Completed · Pinned · Archived');
	});

	it('shows schedule origin, draft tests, truncated links and non-zero attempts', async () => {
		const run = makeRun({
			status: 'completed',
			definitionId: undefined,
			linksTruncated: true,
			links: [{ operationId: 'op-1', attempt: 1, chatId: 'chat-b', attemptCount: 1 }],
			origin: { kind: 'schedule', scheduleId: 'nightly', slotUtc: '2025-01-01T00:00:00.000Z' },
			executorId: remoteExecutor.id,
			attention: { running: 2, awaitingDecision: 1, failed: 0, unknown: 3, budgetLimited: 0 },
		});
		const { dialog } = await openDetails(run, { executors: [remoteExecutor] });

		expect(within(dialog).queryByRole('region', { name: 'Definition ID' })).toBeNull();
		expect(dialog.textContent).toContain('Definition ID');
		expect(dialog.textContent).toContain('Draft test');
		expect(factValues(dialog)).toEqual([
			'Completed',
			'Scheduled · Schedule nightly · slot 2025-01-01T00:00:00.000Z',
			'Worker',
			formatScheduledInstant(run.updatedAt),
			'1 · More steps in run',
		]);
		for (const label of ['Attempts', '2 running', '1 awaiting decision', '3 unknown']) {
			expect(dialog.textContent).toContain(label);
		}
		expect(dialog.textContent).not.toContain('failed');
		expect(dialog.textContent).not.toContain('budget limited');
	});

	it.each([
		['', ''],
		['   ', ' \t'],
	])(
		'labels an ungrouped run as chosen later, not an unavailable executor (%j)',
		async (executorId, projectPath) => {
			const run = makeRun({ executorId, projectPath });
			const { dialog } = await openDetails(run, { executors: [remoteExecutor, localExecutor] });

			expect(factValues(dialog)[2]).toBe('Chosen later');
			const projectLabel = within(dialog).getByText('Project path');
			expect(projectLabel.nextElementSibling?.textContent?.trim()).toBe('Chosen later');
			expect(within(dialog).queryByRole('region', { name: 'Project path' })).toBeNull();
			expect(dialog.textContent).not.toContain('Unavailable executor');
		},
	);

	it.each([
		['local', 'Local'],
		[remoteExecutor.id, 'Worker'],
		['missing-executor', 'Unavailable executor'],
	])('labels executor %s as %s from the loaded executor list', async (executorId, label) => {
		const run = makeRun({ executorId });
		const { dialog } = await openDetails(run, { executors: [remoteExecutor, localExecutor] });

		expect(factValues(dialog)[2]).toBe(label);
	});

	it('lists owned chats with names from the current roster', async () => {
		const run = makeRun({ ownedChatIds: ['chat-a', 'chat-b'] });
		const controls = makeControls([run], {
			chatTitle: (id) => (id === 'chat-a' ? 'Fix flaky test' : ' '),
		});
		const { view, dialog } = await openDetails(run, { controls });

		const list = within(dialog).getByRole('list', { name: 'Owned chats (2)' });
		const rows = within(list).getAllByRole('listitem');
		expect(rows.map((row) => row.getAttribute('data-sidebar-run-details-chat'))).toEqual([
			'chat-a',
			'chat-b',
		]);
		expect(rows[0]?.textContent).toContain('Fix flaky test');
		expect(rows[0]?.textContent).toContain('chat-a');
		expect(rows[1]?.textContent).toContain('Untitled chat');
		expect(rows[1]?.textContent).toContain('chat-b');

		await view.rerender({
			controls: makeControls([run], { chatTitle: (id) => (id === 'chat-a' ? 'Renamed chat' : '') }),
		});
		await waitFor(() =>
			expect(within(list).getAllByRole('listitem')[0]?.textContent).toContain('Renamed chat'),
		);
	});

	it('keeps the other owned chats when one roster lookup fails', async () => {
		const run = makeRun({ ownedChatIds: ['chat-a', 'chat-b', 'chat-c'] });
		const { dialog } = await openDetails(run, {
			controls: makeControls([run], {
				chatTitle: (id) => {
					if (id === 'chat-b') throw new Error('Synthetic roster failure');
					return `Chat ${id}`;
				},
			}),
		});

		const list = within(dialog).getByRole('list', { name: 'Owned chats (3)' });
		const rows = within(list).getAllByRole('listitem');
		expect(
			rows.map(
				(row) =>
					row.getAttribute('data-sidebar-run-details-chat') ??
					row.getAttribute('data-sidebar-run-details-chat-failed'),
			),
		).toEqual(['chat-a', 'chat-b', 'chat-c']);
		expect(rows[0]?.textContent).toContain('Chat chat-a');
		expect(rows[1]?.textContent?.trim()).toBe('Unavailable');
		expect(rows[2]?.textContent).toContain('Chat chat-c');
		expect(screen.getByRole('dialog')).toBe(dialog);
	});

	it('follows the accepted roster and drops a run that leaves it', async () => {
		const run = makeRun({ ownedChatIds: ['chat-a'] });
		const { view, dialog } = await openDetails(run, {
			controls: makeControls([run], { chatTitle: () => 'Fix flaky test' }),
		});
		expect(factValues(dialog)[0]).toBe('Running');

		await view.rerender({ controls: makeControls([makeRun({ status: 'completed' })]) });
		expect(factValues(screen.getByRole('dialog'))[0]).toBe('Completed');

		await view.rerender({ controls: makeControls([]) });
		const unavailable = await screen.findByRole('dialog');
		expect(unavailable.getAttribute('data-sidebar-run-details')).toBe(runId);
		expect(within(unavailable).getByRole('status').textContent).toBe(
			'This workflow run is unavailable.',
		);
		expect(unavailable.textContent).not.toContain(runId);
		expect(unavailable.textContent).not.toContain('Release check');
		expect(unavailable.textContent).not.toContain('Fix flaky test');
		expect(unavailable.querySelector('[data-sidebar-run-details-id]')).toBeNull();
	});

	it('closes on Escape and returns focus to the row menu trigger', async () => {
		const { trigger, dialog } = await openDetails(makeRun());

		await fireEvent.keyDown(dialog, { key: 'Escape' });

		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(trigger));
	});

	it('closes from the close button and without a focus target when the row is gone', async () => {
		const first = await openDetails(makeRun());
		await fireEvent.click(within(first.dialog).getByRole('button', { name: 'Close' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		const second = await openDetails(makeRun());
		second.trigger.remove();
		await fireEvent.keyDown(second.dialog, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('keeps action confirmations on the same host', async () => {
		const run = makeRun();
		const view = renderHost(run);
		await openMenu(view);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Stop' }));

		const dialog = await screen.findByRole('dialog');
		expect(dialog.hasAttribute('data-sidebar-run-details')).toBe(false);
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Stop' }));
		await waitFor(() =>
			expect(stopWorkflowRun).toHaveBeenCalledWith(expect.objectContaining({ runId })),
		);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});
});
