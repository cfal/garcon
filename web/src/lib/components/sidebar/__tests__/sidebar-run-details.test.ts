import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { formatScheduledInstant } from '$lib/scheduling/local-schedule';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ApiMutationOutcomeUnknownError } from '$lib/api/client';
import { archiveWorkflowRun, renameWorkflowRun } from '$lib/api/workflows';
import type { ExecutorSnapshot } from '$shared/executors';
import { WORKFLOW_RUN_NAME_MAX_BYTES } from '$shared/workflow-types';
import type { WorkflowRunResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import type { Confirmation } from '../sidebar-run-confirmation';
import SidebarWorkflowRunItem from '../SidebarWorkflowRunItem.svelte';
import SidebarRunDetailsHost from './SidebarRunDetailsHost.svelte';
import SidebarRunRenameHost from './SidebarRunRenameHost.svelte';

const { copyToClipboard } = vi.hoisted(() => ({ copyToClipboard: vi.fn() }));

vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard }));
vi.mock('$lib/api/workflows', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/workflows')>()),
	archiveWorkflowRun: vi.fn(),
	deleteWorkflowRun: vi.fn(),
	renameWorkflowRun: vi.fn(),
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
		runsAvailable: true,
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
		onRequest?: (request: Confirmation) => void;
	} = {},
) {
	return render(SidebarRunDetailsHost, {
		row: makeRow(run),
		controls: options.controls ?? makeControls([run]),
		isMobile: options.isMobile ?? false,
		executors: options.executors,
		onMoveUp: () => {},
		onMoveDown: () => {},
		onRequest: options.onRequest,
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
		'lists the run menu actions with icons and without Stop (mobile %s)',
		async (isMobile) => {
			const run = makeRun();
			const view = renderHost(run, { isMobile });
			await openMenu(view);
			const items = await screen.findAllByRole('menuitem');
			expect(items.map((item) => item.textContent?.trim())).toEqual([
				'Move up',
				'Move down',
				'Pin',
				'Details',
				'Rename',
			]);
			expect(items[3]?.getAttribute('data-sidebar-run-details-action')).toBe(runId);
			expect(items[4]?.getAttribute('data-sidebar-run-rename-action')).toBe(runId);
			for (const item of items) expect(item.querySelector('svg')).toBeTruthy();
			expect(screen.queryByRole('menuitem', { name: 'Stop' })).toBeNull();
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

	it('shows schedule origin, unsaved runs, truncated links and non-zero attempts', async () => {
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
		expect(dialog.textContent).toContain('Unsaved');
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

	it('closes on Escape on mobile and returns focus to the mobile menu trigger', async () => {
		const requests: Confirmation[] = [];
		const { trigger, dialog } = await openDetails(makeRun(), {
			isMobile: true,
			onRequest: (request) => requests.push(request),
		});

		expect(requests).toHaveLength(1);
		const detailsRequest = requests[0];
		expect(detailsRequest?.action).toBe('details');
		if (detailsRequest?.action !== 'details') {
			throw new Error('Expected a details request');
		}
		expect(detailsRequest.returnFocusTo).toBe(trigger);
		expect(trigger.isConnected).toBe(true);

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
		const run = makeRun({ status: 'completed' });
		const view = renderHost(run);
		await openMenu(view);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Archive' }));

		const dialog = await screen.findByRole('dialog');
		expect(dialog.hasAttribute('data-sidebar-run-details')).toBe(false);
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Archive' }));
		await waitFor(() =>
			expect(archiveWorkflowRun).toHaveBeenCalledWith(expect.objectContaining({ runId })),
		);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});
});

describe('SidebarRunMenu right-click and icons', () => {
	it('renders chat-style icons, separators and one bottom red Delete without Stop', async () => {
		const run = makeRun({ status: 'completed', ownedChatIds: ['chat-a'] });
		const view = renderHost(run);
		await openMenu(view);

		const items = await screen.findAllByRole('menuitem');
		expect(items.map((item) => item.textContent?.trim())).toEqual([
			'Move up',
			'Move down',
			'Pin',
			'Archive',
			'Details',
			'Rename',
			'Delete',
		]);
		for (const item of items) expect(item.querySelector('svg')).toBeTruthy();
		for (const item of items.slice(0, 6))
			expect(item.getAttribute('data-variant')).not.toBe('destructive');
		expect(items[6]?.getAttribute('data-variant')).toBe('destructive');
		expect(items[6]?.querySelector('svg')?.getAttribute('class')).toContain('lucide-trash-2');
		expect(items[5]?.querySelector('svg')?.getAttribute('class')).toContain('lucide-pencil');
		expect(screen.queryByRole('menuitem', { name: 'Stop' })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: 'Delete run' })).toBeNull();

		const menu = screen.getByRole('menu');
		const roles = Array.from(menu.querySelectorAll('[role="menuitem"], [role="separator"]')).map(
			(node) => node.getAttribute('role'),
		);
		expect(roles).toEqual([
			'menuitem',
			'menuitem',
			'separator',
			'menuitem',
			'menuitem',
			'separator',
			'menuitem',
			'menuitem',
			'separator',
			'menuitem',
		]);
	});

	it('omits Stop on active runs while keeping Pin and Details', async () => {
		const view = renderHost(makeRun({ status: 'running' }));
		await openMenu(view);
		expect(
			(await screen.findAllByRole('menuitem')).map((item) => item.textContent?.trim()),
		).toEqual(['Move up', 'Move down', 'Pin', 'Details', 'Rename']);
	});

	it('opens the right-click menu at the cursor offset and opens Details', async () => {
		const run = makeRun({ status: 'completed' });
		const view = renderHost(run);
		const itemEl = view.container.firstElementChild as HTMLElement;
		vi.spyOn(itemEl, 'getBoundingClientRect').mockReturnValue(new DOMRect(10, 20, 360, 76));
		const trigger = view.container.querySelector<HTMLElement>('[data-sidebar-run-menu]')!;

		expect(await fireEvent.contextMenu(trigger, { clientX: 120, clientY: 60 })).toBe(false);
		const anchor = trigger.parentElement as HTMLElement;
		expect(anchor.style.left).toBe('110px');
		expect(anchor.style.top).toBe('40px');
		expect(anchor.classList.contains('sidebar-item-menu-anchor')).toBe(false);
		expect(trigger.getAttribute('tabindex')).toBe('-1');
		await screen.findByRole('menu');

		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Details' }));
		expect((await screen.findByRole('dialog')).getAttribute('data-sidebar-run-details')).toBe(
			runId,
		);
		await fireEvent.keyDown(screen.getByRole('dialog'), { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('hides the desktop status slot while the run actions button is open', async () => {
		const run = makeRun({ status: 'completed' });
		const view = render(SidebarWorkflowRunItem, {
			row: makeRow(run),
			controls: makeControls([run]),
			layout: 'single-line',
			isMobile: false,
			listWidth: 360,
		});
		const slot = view.container.querySelector('[data-slot="sidebar-workflow-run-status-slot"]')!;
		expect(slot.classList).toContain(
			'[@media(hover:hover)_and_(pointer:fine)]:group-has-[.sidebar-item-menu-anchor_[data-state=open]]:opacity-0',
		);
		expect(slot.classList).toContain(
			'[@media(hover:hover)_and_(pointer:fine)]:group-has-[.sidebar-item-menu-anchor_[data-state=open]]:pointer-events-none',
		);
		const trigger = await openMenu(renderHost(run));
		await screen.findByRole('menu');
		expect(trigger.matches('.sidebar-item-menu-anchor [data-state="open"]')).toBe(true);
	});

	it('dismisses right-click menu on Escape and restores the mobile ellipsis trigger after right-click', async () => {
		const desktop = renderHost(makeRun());
		const desktopTrigger = desktop.container.querySelector<HTMLElement>('[data-sidebar-run-menu]')!;
		await fireEvent.contextMenu(desktopTrigger, { clientX: 50, clientY: 30 });
		const menu = await screen.findByRole('menu');
		expect(desktopTrigger.getAttribute('data-state')).toBe('open');
		expect(desktopTrigger.closest('.sidebar-item-menu-anchor')).toBeNull();
		desktopTrigger.focus();
		await fireEvent.keyDown(menu, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(desktopTrigger));
		expect(desktopTrigger.getAttribute('tabindex')).toBe('0');
		expect(
			(desktopTrigger.parentElement as HTMLElement).classList.contains('sidebar-item-menu-anchor'),
		).toBe(true);
		desktop.unmount();

		const mobile = renderHost(makeRun(), { isMobile: true });
		const itemEl = mobile.container.firstElementChild as HTMLElement;
		vi.spyOn(itemEl, 'getBoundingClientRect').mockReturnValue(new DOMRect(10, 20, 360, 76));
		const mobileTrigger = mobile.container.querySelector<HTMLElement>('[data-sidebar-run-menu]')!;
		const inFlowWrapper = mobileTrigger.parentElement as HTMLElement;
		const inFlowWrapperClass = inFlowWrapper.className;
		const inFlowTriggerClass = mobileTrigger.className;
		vi.spyOn(mobileTrigger, 'getBoundingClientRect').mockReturnValue(new DOMRect(326, 20, 44, 76));
		expect(inFlowWrapper.classList.contains('flex')).toBe(true);
		expect(inFlowWrapper.classList.contains('absolute')).toBe(false);
		expect(mobileTrigger.classList.contains('pl-1')).toBe(true);
		expect(mobileTrigger.querySelector('svg')).not.toBeNull();
		expect(mobileTrigger.tabIndex).toBe(0);

		const cursorAnchor = itemEl.querySelector<HTMLElement>('div[aria-hidden="true"]')!;
		expect(cursorAnchor).not.toBeNull();
		expect(cursorAnchor.style.left).toBe('');

		expect(await fireEvent.contextMenu(mobileTrigger, { clientX: 90, clientY: 50 })).toBe(false);
		await screen.findByRole('menu');
		expect(document.querySelector('[data-slot="dropdown-menu-trigger"]')).toBe(mobileTrigger);
		expect(mobileTrigger.getAttribute('aria-expanded')).toBe('true');
		expect(mobileTrigger.getAttribute('data-state')).toBe('open');
		expect(mobileTrigger.parentElement).toBe(inFlowWrapper);
		expect(inFlowWrapper.className).toBe(inFlowWrapperClass);
		expect(mobileTrigger.className).toBe(inFlowTriggerClass);
		expect(mobileTrigger.querySelector('svg')).not.toBeNull();
		expect(mobileTrigger.tabIndex).toBe(0);
		expect(cursorAnchor.classList.contains('size-px')).toBe(true);
		expect(cursorAnchor.classList.contains('opacity-0')).toBe(true);
		expect(cursorAnchor.classList.contains('absolute')).toBe(true);
		expect(cursorAnchor.classList.contains('pointer-events-none')).toBe(true);
		expect(cursorAnchor.style.left).toBe('80px');
		expect(cursorAnchor.style.top).toBe('30px');

		await fireEvent.keyDown(screen.getByRole('menu'), { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await waitFor(() => expect(mobileTrigger.getAttribute('aria-expanded')).toBe('false'));
		expect(mobileTrigger.getAttribute('data-state')).toBe('closed');
		expect(mobileTrigger.parentElement).toBe(inFlowWrapper);
		expect(inFlowWrapper.className).toBe(inFlowWrapperClass);
		expect(mobileTrigger.className).toBe(inFlowTriggerClass);
		expect(cursorAnchor.style.left).toBe('');

		await fireEvent.click(mobileTrigger);
		await screen.findByRole('menu');
		expect(mobileTrigger.getAttribute('aria-expanded')).toBe('true');
		expect(mobileTrigger.parentElement).toBe(inFlowWrapper);
		expect(inFlowWrapper.className).toBe(inFlowWrapperClass);
		expect(mobileTrigger.className).toBe(inFlowTriggerClass);
		expect(mobileTrigger.querySelector('svg')).not.toBeNull();
		expect(cursorAnchor.style.left).toBe('');
	});
});

describe('SidebarRunRenameDialog', () => {
	const renamed: WorkflowRunResponse = {
		run: {
			runId,
			name: 'Release v2',
			status: 'completed',
			origin: { kind: 'manual' },
			archived: false,
			bundleDigest: 'digest',
			journalVersion: 3,
			isUnsaved: false,
			createdAt: '2025-01-01T00:00:00.000Z',
			updatedAt: '2025-01-01T00:00:00.000Z',
		},
	};

	function renameRequest(requestId: string): Confirmation {
		return {
			action: 'rename',
			command: { runId, requestId },
			runName: 'Release check',
			chats: new Map(),
		};
	}

	function renameCalls() {
		return vi.mocked(renameWorkflowRun).mock.calls.map(([request]) => request);
	}

	function inputOf(dialog: HTMLElement): HTMLInputElement {
		return within(dialog).getByRole('textbox', { name: 'Rename run' }) as HTMLInputElement;
	}

	function buttonOf(dialog: HTMLElement, name: string): HTMLButtonElement {
		return within(dialog).getByRole('button', { name }) as HTMLButtonElement;
	}

	function deferredResponse(): {
		promise: Promise<WorkflowRunResponse>;
		settle(response: WorkflowRunResponse): void;
	} {
		let settle: (response: WorkflowRunResponse) => void = () => {};
		const promise = new Promise<WorkflowRunResponse>((resolve) => {
			settle = resolve;
		});
		return { promise, settle };
	}

	async function typeName(input: HTMLInputElement, value: string): Promise<void> {
		await fireEvent.input(input, { target: { value } });
	}

	async function requestRename(view: ReturnType<typeof renderHost>): Promise<HTMLElement> {
		await openMenu(view);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Rename' }));
		return screen.findByRole('dialog', { name: 'Rename run' });
	}

	async function openRename(
		run: WorkflowSidebarRun,
		options: Parameters<typeof renderHost>[1] = {},
	) {
		const controls = options.controls ?? makeControls([run]);
		const view = renderHost(run, { ...options, controls });
		const dialog = await requestRename(view);
		return { view, controls, dialog, input: inputOf(dialog) };
	}

	it.each([
		['running', { status: 'running' } as Partial<WorkflowSidebarRun>],
		['completed', { status: 'completed' } as Partial<WorkflowSidebarRun>],
		['archived', { status: 'completed', isArchived: true } as Partial<WorkflowSidebarRun>],
	])(
		'offers Rename with a pencil right after Details on a %s run on desktop and mobile',
		async (_, overrides) => {
			for (const isMobile of [false, true]) {
				const view = renderHost(makeRun(overrides), { isMobile });
				await openMenu(view);
				const items = await screen.findAllByRole('menuitem');
				const labels = items.map((item) => item.textContent?.trim());
				const details = labels.indexOf('Details');
				expect(details).toBeGreaterThan(-1);
				expect(labels[details + 1]).toBe('Rename');
				if (overrides.isArchived) {
					expect(labels).toEqual(['Move up', 'Move down', 'Details', 'Rename', 'Delete']);
				}
				const rename = items[details + 1]!;
				expect(rename.getAttribute('data-sidebar-run-rename-action')).toBe(runId);
				expect(rename.getAttribute('data-variant')).not.toBe('destructive');
				expect(rename.querySelector('svg')?.getAttribute('class')).toContain('lucide-pencil');
				view.unmount();
			}
		},
	);

	it('opens with the run name selected and focused, without sending a request', async () => {
		const { dialog, input } = await openRename(makeRun());
		expect(input.value).toBe('Release check');
		await waitFor(() => expect(document.activeElement).toBe(input));
		expect(input.selectionStart).toBe(0);
		expect(input.selectionEnd).toBe('Release check'.length);
		expect(buttonOf(dialog, 'Save').disabled).toBe(false);
		expect(renameWorkflowRun).not.toHaveBeenCalled();
	});

	it.each(['Save button', 'Enter'])(
		'sends the trimmed name under the id captured at open from the %s, then closes and refreshes',
		async (route) => {
			const { dialog, input, controls } = await openRename(makeRun());
			await typeName(input, '  Release v2  ');
			vi.mocked(renameWorkflowRun).mockResolvedValueOnce(renamed);
			if (route === 'Save button') await fireEvent.click(buttonOf(dialog, 'Save'));
			else await fireEvent.keyDown(input, { key: 'Enter' });
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
			expect(renameCalls()).toEqual([{ runId, requestId: expect.any(String), name: 'Release v2' }]);
			expect(controls.refresh).toHaveBeenCalledTimes(1);
		},
	);

	it.each(['Save button', 'Enter'])('ignores a blank name from the %s', async (route) => {
		const { dialog, input } = await openRename(makeRun());
		await typeName(input, ' \t ');
		expect(buttonOf(dialog, 'Save').disabled).toBe(true);
		if (route === 'Save button') await fireEvent.click(buttonOf(dialog, 'Save'));
		else await fireEvent.keyDown(input, { key: 'Enter' });
		expect(renameWorkflowRun).not.toHaveBeenCalled();
		expect(screen.getByRole('dialog', { name: 'Rename run' })).toBe(dialog);
	});

	it.each(['Save button', 'Enter'])(
		'refuses a name over 512 UTF-8 bytes from the %s and explains why',
		async (route) => {
			const { dialog, input } = await openRename(makeRun());
			await typeName(input, `${'é'.repeat(WORKFLOW_RUN_NAME_MAX_BYTES / 2)}a`);
			const alert = within(dialog).getByRole('alert');
			expect(input.getAttribute('aria-invalid')).toBe('true');
			expect(input.getAttribute('aria-describedby')).toBe(alert.id);
			expect(alert.textContent).toBe(
				`Title must be at most ${WORKFLOW_RUN_NAME_MAX_BYTES} UTF-8 bytes.`,
			);
			expect(buttonOf(dialog, 'Save').disabled).toBe(true);
			if (route === 'Save button') await fireEvent.click(buttonOf(dialog, 'Save'));
			else await fireEvent.keyDown(input, { key: 'Enter' });
			expect(renameWorkflowRun).not.toHaveBeenCalled();
			expect(screen.getByRole('dialog', { name: 'Rename run' })).toBe(dialog);
		},
	);

	it('accepts a name of exactly 512 UTF-8 bytes', async () => {
		const name = 'é'.repeat(WORKFLOW_RUN_NAME_MAX_BYTES / 2);
		const { dialog, input } = await openRename(makeRun());
		await typeName(input, name);
		vi.mocked(renameWorkflowRun).mockResolvedValueOnce(renamed);
		await fireEvent.click(buttonOf(dialog, 'Save'));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(renameCalls()).toEqual([{ runId, requestId: expect.any(String), name }]);
	});

	it.each(['Escape', 'Cancel'])('closes from %s without sending', async (route) => {
		const { dialog, input } = await openRename(makeRun());
		if (route === 'Escape') await fireEvent.keyDown(input, { key: 'Escape' });
		else await fireEvent.click(buttonOf(dialog, 'Cancel'));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(renameWorkflowRun).not.toHaveBeenCalled();
	});

	it('ignores Enter that confirms an IME composition', async () => {
		const { dialog, input } = await openRename(makeRun());
		await typeName(input, 'リリース確認');
		await fireEvent.keyDown(input, { key: 'Enter', isComposing: true });
		expect(renameWorkflowRun).not.toHaveBeenCalled();
		expect(screen.getByRole('dialog', { name: 'Rename run' })).toBe(dialog);
	});

	it('keeps the dialog and typed name after a lost reply and reuses the request id for an unchanged retry', async () => {
		const { dialog, input, controls } = await openRename(makeRun());
		vi.mocked(renameWorkflowRun).mockRejectedValueOnce(
			new ApiMutationOutcomeUnknownError('Reply lost'),
		);
		await typeName(input, '  Release v2  ');
		await fireEvent.click(buttonOf(dialog, 'Save'));
		await waitFor(() => expect(within(dialog).getByRole('alert').textContent).toBe('Reply lost'));
		expect(screen.getByRole('dialog', { name: 'Rename run' })).toBe(dialog);
		expect(input.value).toBe('  Release v2  ');
		expect(buttonOf(dialog, 'Save').disabled).toBe(false);
		expect(controls.refresh).toHaveBeenCalledTimes(1);
		const [lost] = renameCalls();
		expect(lost).toEqual({ runId, requestId: expect.any(String), name: 'Release v2' });

		vi.mocked(renameWorkflowRun).mockResolvedValueOnce(renamed);
		await fireEvent.click(buttonOf(dialog, 'Save'));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(renameCalls()).toEqual([lost, lost]);
		expect(controls.refresh).toHaveBeenCalledTimes(2);
	});

	it('mints a fresh request id whenever the name changes between attempts', async () => {
		const { dialog, input } = await openRename(makeRun());
		const lostReply = () => new ApiMutationOutcomeUnknownError('Reply lost');
		vi.mocked(renameWorkflowRun).mockRejectedValueOnce(lostReply());
		await typeName(input, 'Alpha');
		await fireEvent.click(buttonOf(dialog, 'Save'));
		await waitFor(() => expect(within(dialog).getByRole('alert').textContent).toBe('Reply lost'));

		vi.mocked(renameWorkflowRun).mockRejectedValueOnce(lostReply());
		await typeName(input, 'Beta');
		await fireEvent.click(buttonOf(dialog, 'Save'));
		await waitFor(() => expect(renameCalls()).toHaveLength(2));
		await waitFor(() => expect(buttonOf(dialog, 'Save').disabled).toBe(false));

		vi.mocked(renameWorkflowRun).mockResolvedValueOnce(renamed);
		await typeName(input, '  Alpha  ');
		await fireEvent.click(buttonOf(dialog, 'Save'));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

		const [alpha, beta, alphaAgain] = renameCalls();
		expect([alpha?.name, beta?.name, alphaAgain?.name]).toEqual(['Alpha', 'Beta', 'Alpha']);
		expect(new Set([alpha?.requestId, beta?.requestId, alphaAgain?.requestId]).size).toBe(3);
	});

	it('submits once while the request is pending and keeps the dialog open', async () => {
		const pending = deferredResponse();
		vi.mocked(renameWorkflowRun).mockReturnValueOnce(pending.promise);
		const { dialog, input, controls } = await openRename(makeRun());
		await fireEvent.click(buttonOf(dialog, 'Save'));
		await waitFor(() => expect(buttonOf(dialog, 'Save').disabled).toBe(true));
		expect(buttonOf(dialog, 'Cancel').disabled).toBe(true);

		await fireEvent.keyDown(input, { key: 'Enter' });
		await fireEvent.keyDown(input, { key: 'Escape' });
		await fireEvent.keyDown(dialog, { key: 'Escape' });
		await fireEvent.click(buttonOf(dialog, 'Save'));
		expect(renameWorkflowRun).toHaveBeenCalledTimes(1);
		expect(screen.getByRole('dialog', { name: 'Rename run' })).toBe(dialog);
		expect(controls.refresh).not.toHaveBeenCalled();

		pending.settle(renamed);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(renameWorkflowRun).toHaveBeenCalledTimes(1);
		expect(controls.refresh).toHaveBeenCalledTimes(1);
	});

	it('does not let a settled request close a dialog that replaced it', async () => {
		const pending = deferredResponse();
		vi.mocked(renameWorkflowRun).mockReturnValueOnce(pending.promise);
		const onclosed = vi.fn();
		const view = render(SidebarRunRenameHost, {
			run: makeRun(),
			request: renameRequest('open-1'),
			refresh: vi.fn(),
			onclosed,
		});
		const first = await screen.findByRole('dialog', { name: 'Rename run' });
		await fireEvent.click(buttonOf(first, 'Save'));
		expect(renameWorkflowRun).toHaveBeenCalledTimes(1);

		await view.rerender({ show: false });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await view.rerender({ show: true });
		const replacement = await screen.findByRole('dialog', { name: 'Rename run' });

		pending.settle(renamed);
		await waitFor(() => expect(buttonOf(replacement, 'Save').disabled).toBe(false));
		expect(screen.getByRole('dialog', { name: 'Rename run' })).toBe(replacement);
		expect(onclosed).not.toHaveBeenCalled();
	});

	it('blocks saving when the run disappears while the dialog is open', async () => {
		const run = makeRun();
		const view = render(SidebarRunRenameHost, {
			run,
			request: renameRequest('open-1'),
			refresh: vi.fn(),
		});
		const dialog = await screen.findByRole('dialog', { name: 'Rename run' });
		expect(buttonOf(dialog, 'Save').disabled).toBe(false);
		await view.rerender({ run: null });
		await waitFor(() =>
			expect(within(dialog).getByRole('alert').textContent).toBe(
				'This workflow run is unavailable.',
			),
		);
		expect(buttonOf(dialog, 'Save').disabled).toBe(true);
		await fireEvent.keyDown(inputOf(dialog), { key: 'Enter' });
		await fireEvent.click(buttonOf(dialog, 'Save'));
		expect(renameWorkflowRun).not.toHaveBeenCalled();
	});

	it('keeps the name captured when the dialog opened while the sidebar name changes', async () => {
		const run = makeRun();
		const view = render(SidebarRunRenameHost, {
			run,
			request: renameRequest('open-1'),
			refresh: vi.fn(),
		});
		const dialog = await screen.findByRole('dialog', { name: 'Rename run' });
		await view.rerender({ run: { ...run, name: 'Renamed elsewhere' } });
		await waitFor(() => expect(inputOf(dialog).value).toBe('Release check'));
	});
});
