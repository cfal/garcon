import { sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { fireEvent, render, screen, waitFor, cleanup } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowSidebarAttention, WorkflowSidebarRun } from '$shared/workflow-types';
import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
import SidebarWorkflowRunItemHost from './SidebarWorkflowRunItemHost.svelte';
import SidebarVirtualSortableChatListHost from './SidebarVirtualSortableChatListHost.svelte';
import SidebarWorkflowRunItem from '../SidebarWorkflowRunItem.svelte';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';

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
		hasUnresolvedAttempts: true,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

function makeAttention(
	overrides: Partial<WorkflowSidebarAttention> = {},
): WorkflowSidebarAttention {
	return {
		running: 0,
		awaitingDecision: 0,
		failed: 0,
		unknown: 0,
		budgetLimited: 0,
		...overrides,
	};
}

function makeRunRow(
	run: WorkflowSidebarRun = makeRun(),
	overrides: Partial<SidebarVirtualWorkflowRunRow> = {},
): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		sortable: sortableRun(run),
		key: `run:${run.runId}`,
		depth: 0,
		run,
		isCollapsed: false,
		collapsible: true,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
		...overrides,
	};
}

describe('SidebarWorkflowRunItem', () => {
	it('shows approval attention separately from workflow decisions and removes it on revocation', async () => {
		const run = makeRun({ attention: makeAttention({ running: 1, awaitingDecision: 1 }) });
		const row = makeRunRow(run);
		if (!('run' in row.sortable.chat)) throw new Error('Expected workflow row');
		const sortable = { ...row.sortable, chat: { ...row.sortable.chat, approvals: 1 } };
		const view = render(SidebarWorkflowRunItemHost, { row: { ...row, sortable } });
		const badge = () =>
			view.container.querySelector('[data-sidebar-workflow-attention="approvals"]');
		expect(badge()?.getAttribute('title')).toBe('Agent chats awaiting approval (1)');
		await view.rerender({ row });
		expect(badge()).toBeNull();
		expect(
			view.container.querySelector('[data-sidebar-workflow-attention="awaitingDecision"]'),
		).not.toBeNull();
	});

	it('renders run status, origin, attention and exposes distinct actions', async () => {
		const onOpenRun = vi.fn();
		const onToggle = vi.fn();
		const run = makeRun({
			status: 'running',
			attention: makeAttention({
				running: 2,
				awaitingDecision: 1,
				failed: 1,
				unknown: 1,
				budgetLimited: 1,
			}),
		});
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(run, { unread: 2, processing: 1 }),
			layout: 'detailed',
			onOpenRun,
			onToggle,
		});

		const root = view.container.querySelector<HTMLElement>(
			'[data-sidebar-workflow-key="run:run-1"]',
		);
		expect(root).not.toBeNull();
		expect(root?.getAttribute('data-sidebar-workflow-row')).toBe('workflow-run');
		expect(root?.getAttribute('data-sidebar-row-depth')).toBe('0');
		expect(root?.getAttribute('data-sidebar-workflow-unresolved')).toBe('true');
		expect(root?.getAttribute('tabindex')).toBe('-1');
		root?.focus();
		expect(document.activeElement).toBe(root);

		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton).not.toBeNull();
		expect(runButton?.textContent).toContain('Release check');
		expect(runButton?.textContent).toContain('Running');
		expect(runButton?.textContent).toContain('Manual');
		expect(runButton?.querySelector('[data-sidebar-workflow-status="running"]')?.textContent).toBe(
			'Running',
		);
		expect(runButton?.querySelector('[data-sidebar-workflow-origin="manual"]')?.textContent).toBe(
			'Manual',
		);

		const expectedAttention: [string, string][] = [
			['awaitingDecision', '1 awaiting decision'],
			['failed', '1 failed'],
			['unknown', '1 unknown'],
			['budgetLimited', '1 budget limited'],
			['running', '2 running'],
			['processing', '1 working'],
			['unread', '2 unread'],
		];
		for (const [key, label] of expectedAttention) {
			const badge = runButton?.querySelector(`[data-sidebar-workflow-attention="${key}"]`);
			expect(badge?.textContent).toContain(label);
		}

		expect(root?.firstElementChild).toBe(runButton);
		expect(runButton?.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(runButton!);
		expect(onOpenRun).toHaveBeenCalledWith('run-1');
		await fireEvent.keyDown(runButton!, { key: 'ArrowLeft' });
		expect(onToggle).toHaveBeenCalledWith('run:run-1');
		await fireEvent.keyDown(runButton!, { key: 'ArrowRight' });
		expect(onToggle).toHaveBeenCalledTimes(1);
	});

	it('keeps a pending decision badge visible while the run is running', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(
				makeRun({
					status: 'running',
					attention: makeAttention({ running: 1, awaitingDecision: 2 }),
				}),
			),
		});
		const badge = view.container.querySelector(
			'[data-sidebar-workflow-attention="awaitingDecision"]',
		);
		expect(badge?.textContent).toContain('2 awaiting decision');
		expect(
			view.container.querySelector('[data-sidebar-workflow-attention="running"]')?.textContent,
		).toContain('1 running');
	});

	it('expands a collapsed run from the keyboard', async () => {
		const onToggle = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun(), { isCollapsed: true }),
			onToggle,
		});
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton?.getAttribute('aria-expanded')).toBe('false');

		await fireEvent.keyDown(runButton!, { key: 'ArrowLeft' });
		expect(onToggle).not.toHaveBeenCalled();
		await fireEvent.keyDown(runButton!, { key: 'ArrowRight' });
		expect(onToggle).toHaveBeenCalledWith('run:run-1');
	});

	it('renders jump-only chat links without opening the run', async () => {
		const onOpenChat = vi.fn();
		const onOpenRun = vi.fn();
		const run = makeRun({
			links: [{ operationId: 'op-1', attempt: 2, chatId: 'chat-a', attemptCount: 3 }],
		});
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(run, { jumpChatIds: ['chat-a', 'chat-b'] }),
			chatTitles: { 'chat-a': 'Fix flaky test', 'chat-b': '   ' },
			onOpenChat,
			onOpenRun,
		});
		const links = view.container.querySelector('[data-sidebar-workflow-jump-links]');
		expect(links?.getAttribute('role')).toBe('group');
		expect(links?.getAttribute('aria-label')).toBe('Linked chats');

		const linkA = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-jump-chat="chat-a"]',
		);
		const linkB = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-jump-chat="chat-b"]',
		);
		expect(linkA?.getAttribute('aria-label')).toBe(
			'Open chat Fix flaky test, Operation op-1, attempt 2, 3 confirmed',
		);
		expect(linkB?.getAttribute('aria-label')).toBe('Open chat chat-b');
		expect(linkA?.getAttribute('title')).toBe(
			'Open chat Fix flaky test, Operation op-1, attempt 2, 3 confirmed',
		);
		expect(view.container.querySelector('[data-sidebar-workflow-jump-overflow]')).toBeNull();

		await fireEvent.click(linkA!);
		expect(onOpenChat).toHaveBeenCalledWith('chat-a');
		expect(onOpenRun).not.toHaveBeenCalled();
	});

	it('keeps desktop inline links and overflows remaining jumps', async () => {
		const links = [0, 1, 2].map((index) => ({
			operationId: `op-${index}`,
			attempt: index + 1,
			chatId: `chat-${index}`,
			attemptCount: 2,
		}));
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun({ links }), {
				jumpChatIds: links.map((link) => link.chatId),
			}),
			chatTitles: { 'chat-0': 'First chat', 'chat-1': 'Second chat', 'chat-2': 'Third chat' },
		});
		const inline = Array.from(view.container.querySelectorAll('[data-sidebar-workflow-jump-chat]'));
		expect(inline.map((button) => button.getAttribute('data-sidebar-workflow-jump-chat'))).toEqual([
			'chat-0',
			'chat-1',
		]);
		const trigger = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-jump-overflow]',
		);
		expect(trigger?.getAttribute('aria-label')).toBe('Linked chats (+1)');
		expect(trigger?.textContent).toContain('+1');
		await fireEvent.click(trigger!);
		await waitFor(() => expect(screen.getAllByRole('menuitem')).toHaveLength(1));
		expect(
			screen.getAllByRole('menuitem')[0]?.getAttribute('data-sidebar-workflow-jump-chat'),
		).toBe('chat-2');
	});

	it('lists two jump links in one mobile menu with visible details', async () => {
		const onOpenChat = vi.fn();
		const links = [
			{ operationId: 'op-first', attempt: 2, chatId: 'chat-first', attemptCount: 1 },
			{ operationId: 'op-second', attempt: 1, chatId: 'chat-second', attemptCount: 3 },
		];
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun({ links }), {
				jumpChatIds: ['chat-first', 'chat-second'],
			}),
			layout: 'detailed',
			isMobile: true,
			chatTitles: { 'chat-first': 'First chat', 'chat-second': 'Second chat' },
			onOpenChat,
		});
		expect(view.container.querySelectorAll('[data-sidebar-workflow-jump-chat]')).toHaveLength(0);
		const trigger = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-jump-overflow]',
		);
		expect(trigger?.getAttribute('aria-label')).toBe('Linked chats (2)');
		expect(trigger?.textContent).toContain('2');
		await fireEvent.click(trigger!);
		await waitFor(() => expect(screen.getAllByRole('menuitem')).toHaveLength(2));
		const items = screen.getAllByRole('menuitem');
		expect(items[0]?.textContent).toContain('First chat');
		expect(items[0]?.textContent).toContain('Operation op-first, attempt 2, 1 confirmed');
		expect(items[1]?.textContent).toContain('Second chat');
		expect(items[1]?.textContent).toContain('Operation op-second, attempt 1, 3 confirmed');
		await fireEvent.click(items[0]!);
		expect(onOpenChat).toHaveBeenCalledWith('chat-first');
	});

	it('lists mixed owned and jump links in one mobile menu without unavailable links', async () => {
		const onOpenChat = vi.fn();
		const onOpenRun = vi.fn();
		const longOperationId = `operation-${'x'.repeat(96)}`;
		const links = [
			{ operationId: 'op-pinned', attempt: 1, chatId: 'chat-pinned', attemptCount: 2 },
			{ operationId: longOperationId, attempt: 2, chatId: 'chat-owned', attemptCount: 1 },
			{ operationId: 'op-missing', attempt: 3, chatId: 'chat-missing', attemptCount: 1 },
		];
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun({ links }), {
				jumpChatIds: ['chat-pinned'],
				containsChat: (chatId) => chatId === 'chat-owned',
			}),
			layout: 'detailed',
			isMobile: true,
			chatTitles: {
				'chat-pinned': 'Pinned chat',
				'chat-owned': 'Owned chat',
				'chat-missing': 'Hidden chat',
			},
			onOpenChat,
			onOpenRun,
		});
		const trigger = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-jump-overflow]',
		);
		expect(trigger?.getAttribute('aria-label')).toBe('Linked chats (2)');
		expect(view.container.querySelectorAll('[data-sidebar-workflow-jump-chat]')).toHaveLength(0);
		await fireEvent.click(trigger!);
		await waitFor(() => expect(screen.getAllByRole('menuitem')).toHaveLength(2));
		const items = screen.getAllByRole('menuitem');
		expect(items.map((item) => item.getAttribute('data-sidebar-workflow-jump-chat'))).toEqual([
			'chat-pinned',
			'chat-owned',
		]);
		expect(items[0]?.textContent).toContain('Pinned chat');
		expect(items[0]?.textContent).toContain('Operation op-pinned, attempt 1, 2 confirmed');
		expect(items[1]?.textContent).toContain('Owned chat');
		expect(items[1]?.textContent).toContain(`Operation ${longOperationId}, attempt 2, 1 confirmed`);
		const detail = items[1]?.querySelector<HTMLElement>('.break-all');
		expect(detail?.textContent).toContain('attempt 2, 1 confirmed');
		expect(detail?.className).not.toContain('truncate');
		expect(document.body.textContent).not.toContain('Hidden chat');
		expect(document.body.textContent).not.toContain('op-missing');
		await fireEvent.click(items[1]!);
		expect(onOpenChat).toHaveBeenCalledWith('chat-owned');
		expect(onOpenRun).not.toHaveBeenCalled();
	});

	it('shows operation, attempt and confirmed count separately for retried links', () => {
		const run = makeRun({
			links: [{ operationId: 'op-retry', attempt: 2, chatId: 'chat-retry', attemptCount: 1 }],
		});
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(run, { jumpChatIds: ['chat-retry'] }),
			chatTitles: { 'chat-retry': 'Retry chat' },
		});
		const link = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-jump-chat="chat-retry"]',
		);
		expect(link?.getAttribute('aria-label')).toBe(
			'Open chat Retry chat, Operation op-retry, attempt 2, 1 confirmed',
		);
		expect(link?.getAttribute('title')).toBe(
			'Open chat Retry chat, Operation op-retry, attempt 2, 1 confirmed',
		);
		expect(link?.getAttribute('aria-label')).not.toContain('attempt 2 of 1');
	});

	it('exposes compact owned chat details on the run control only for contained links', () => {
		const onOpenRun = vi.fn();
		const run = makeRun({
			links: [
				{ operationId: 'op-owned', attempt: 2, chatId: 'chat-owned', attemptCount: 1 },
				{ operationId: 'op-delegated', attempt: 1, chatId: 'chat-delegated', attemptCount: 4 },
				{ operationId: 'op-pinned', attempt: 1, chatId: 'chat-pinned', attemptCount: 1 },
				{ operationId: 'op-missing', attempt: 3, chatId: 'chat-missing', attemptCount: 2 },
			],
		});
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(run, {
				jumpChatIds: ['chat-pinned'],
				containsChat: (chatId) => chatId === 'chat-owned' || chatId === 'chat-delegated',
			}),
			chatTitles: {
				'chat-owned': 'Owned chat',
				'chat-delegated': 'Delegated chat',
				'chat-pinned': 'Pinned chat',
			},
			onOpenRun,
		});
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton?.title).toBe(
			'Release check · Linked chat Owned chat, Operation op-owned, attempt 2, 1 confirmed · Linked chat Delegated chat, Operation op-delegated, attempt 1, 4 confirmed',
		);
		expect(runButton?.title).not.toContain('op-pinned');
		expect(runButton?.title).not.toContain('op-missing');
		const ownedSpans = Array.from(
			runButton?.querySelectorAll('[data-sidebar-workflow-owned-link]') ?? [],
		);
		expect(ownedSpans.map((span) => span.getAttribute('data-sidebar-workflow-owned-link'))).toEqual(
			['chat-owned', 'chat-delegated'],
		);
		expect(ownedSpans[0]?.textContent).toBe(
			'Linked chat Owned chat, Operation op-owned, attempt 2, 1 confirmed',
		);
		expect(runButton?.textContent).toContain(
			'Linked chat Owned chat, Operation op-owned, attempt 2, 1 confirmed',
		);
		expect(runButton?.textContent).not.toContain('attempt 2 of 1');
		expect(view.container.querySelectorAll('button')).toHaveLength(2);
	});

	it('exposes all linked chats through an accessible overflow menu on mobile', async () => {
		const onOpenChat = vi.fn();
		const onOpenRun = vi.fn();
		const links = Array.from({ length: 32 }, (_, index) => ({
			operationId: `op-${index}`,
			attempt: index + 1,
			chatId: `chat-${index}`,
			attemptCount: 40,
		}));
		const chatTitles = Object.fromEntries(
			links.map((link, index) => [link.chatId, `Linked chat ${index}`]),
		);
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun({ links }), {
				jumpChatIds: links.map((link) => link.chatId),
			}),
			layout: 'detailed',
			isMobile: true,
			chatTitles,
			onOpenChat,
			onOpenRun,
		});

		const inlineButtons = Array.from(
			view.container.querySelectorAll<HTMLButtonElement>('[data-sidebar-workflow-jump-chat]'),
		);
		expect(inlineButtons).toHaveLength(0);
		const overflowTrigger = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-jump-overflow]',
		);
		expect(overflowTrigger?.getAttribute('aria-label')).toBe('Linked chats (32)');
		expect(overflowTrigger?.textContent).toContain('32');

		overflowTrigger?.focus();
		expect(document.activeElement).toBe(overflowTrigger);
		await fireEvent.keyDown(overflowTrigger!, { key: 'ArrowDown' });
		await waitFor(() => expect(screen.getAllByRole('menuitem')).toHaveLength(32));
		const menuItems = screen.getAllByRole('menuitem');
		expect(menuItems[0]?.getAttribute('data-sidebar-workflow-jump-chat')).toBe('chat-0');
		expect(menuItems[0]?.getAttribute('aria-label')).toBe(
			'Open chat Linked chat 0, Operation op-0, attempt 1, 40 confirmed',
		);
		expect(menuItems[0]?.textContent).toContain('Operation op-0, attempt 1, 40 confirmed');
		expect(menuItems[31]?.getAttribute('data-sidebar-workflow-jump-chat')).toBe('chat-31');
		expect(menuItems[31]?.getAttribute('aria-label')).toBe(
			'Open chat Linked chat 31, Operation op-31, attempt 32, 40 confirmed',
		);
		await waitFor(() => expect(document.activeElement).toBe(menuItems[0]));

		const reachable = new Set<string>();
		for (const item of menuItems) {
			reachable.add(item.getAttribute('data-sidebar-workflow-jump-chat') ?? '');
		}
		expect(reachable.size).toBe(32);

		await fireEvent.keyDown(menuItems[0]!, { key: 'ArrowDown' });
		await waitFor(() => expect(document.activeElement).toBe(menuItems[1]));
		await fireEvent.keyDown(menuItems[1]!, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menuitem')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(overflowTrigger));

		await fireEvent.click(overflowTrigger!);
		await waitFor(() => expect(screen.getAllByRole('menuitem')).toHaveLength(32));
		const target = screen
			.getAllByRole('menuitem')
			.find((item) => item.getAttribute('data-sidebar-workflow-jump-chat') === 'chat-20');
		expect(target).toBeDefined();
		await fireEvent.click(target!);
		expect(onOpenChat).toHaveBeenCalledWith('chat-20');
		expect(onOpenRun).not.toHaveBeenCalled();
	});

	it('marks truncated links and unsaved runs without hiding status', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(
				makeRun({
					status: 'completed',
					definitionId: undefined,
					linksTruncated: true,
					origin: {
						kind: 'schedule',
						scheduleId: 'schedule-1',
						slotUtc: '2025-01-01T00:00:00.000Z',
					},
				}),
			),
			layout: 'detailed',
		});
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton?.textContent).toContain('Completed');
		expect(runButton?.textContent).toContain('Scheduled');
		expect(runButton?.textContent).toContain('Unsaved');
		expect(runButton?.textContent).toContain('More steps in run');
		expect(runButton?.querySelector('[data-sidebar-workflow-origin="schedule"]')).not.toBeNull();
	});

	it('keeps single-line rows compact while preserving accessible status text', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(
				makeRun({
					status: 'needs-attention',
					definitionId: undefined,
					linksTruncated: true,
				}),
			),
			layout: 'single-line',
		});
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton?.querySelector('[data-slot="sidebar-workflow-run-meta"]')).toBeNull();
		expect(runButton?.textContent).toContain('Needs attention');
		expect(runButton?.textContent).toContain('Manual');
		expect(runButton?.textContent).toContain('Unsaved');
		expect(runButton?.textContent).toContain('More steps in run');
	});

	it('renders non-collapsible runs without a disclosure control or chat controls', async () => {
		const onOpenRun = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun(), { collapsible: false }),
			onOpenRun,
		});
		expect(view.container.querySelector('[data-sidebar-workflow-disclosure]')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Chat actions' })).toBeNull();
		expect(screen.queryByRole('menuitem')).toBeNull();
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		await fireEvent.click(runButton!);
		expect(onOpenRun).toHaveBeenCalledWith('run-1');
	});

	it('renders selected run rows with aria-current and selection data', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun(), { selected: true }),
		});
		const root = view.container.querySelector('[data-sidebar-workflow-key="run:run-1"]');
		expect(root?.getAttribute('data-sidebar-workflow-selected')).toBe('true');
		const runButton = view.container.querySelector('[data-sidebar-workflow-run="run-1"]');
		expect(runButton?.getAttribute('aria-current')).toBe('page');
	});

	it('ignores branch shortcuts when search forces the branch open', async () => {
		const onToggle = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun(), { collapsible: false }),
			onToggle,
		});
		const button = view.container.querySelector('[data-sidebar-workflow-run]')!;
		await fireEvent.keyDown(button, { key: 'ArrowLeft' });
		await fireEvent.keyDown(button, { key: 'ArrowRight' });
		expect(onToggle).not.toHaveBeenCalled();
	});

	it('shows only one child count for a mobile branch with owned links', () => {
		const row = makeRunRow(
			makeRun({ links: [{ chatId: 'owned', operationId: 'op', attempt: 1, attemptCount: 1 }] }),
			{ containsChat: () => true },
		);
		row.sortable.branch = {
			collapseKey: 'branch',
			isCollapsed: false,
			collapsible: true,
			descendants: 1,
			processing: 0,
			unread: 1,
			activity: 0,
			containsChat: () => true,
		};
		const view = render(SidebarWorkflowRunItemHost, { row, isMobile: true });
		expect(view.container.querySelectorAll('[data-sidebar-branch-summary]')).toHaveLength(1);
		expect(view.container.querySelector('[data-sidebar-workflow-jump-overflow]')).toBeNull();
		expect(view.container.querySelector('[data-sidebar-workflow-owned-link]')).toBeTruthy();
	});
	it.each([
		['completed', false, 'font-normal'],
		['failed', false, 'font-bold'],
		['failed', true, 'font-normal'],
	] as const)('matches chat emphasis for %s selected=%s', (status, selected, weight) => {
		const row = makeRunRow(makeRun({ status }), { selected });
		const view = render(SidebarWorkflowRunItemHost, { row });
		expect(
			view.container
				.querySelector('[data-slot="sidebar-workflow-run-title"] > span')
				?.classList.contains(weight),
		).toBe(true);
	});
	it('keeps run actions accessible on mobile rows', async () => {
		const onOpenRun = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun()),
			isMobile: true,
			onOpenRun,
		});
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton).not.toBeNull();
		await fireEvent.click(runButton!);
		expect(onOpenRun).toHaveBeenCalledWith('run-1');
	});

	it.each(['single-line', 'compact', 'detailed'] as const)(
		'shares right status slot placement for action and approval items in %s layout',
		(layout) => {
			const run = makeRun({
				status: 'needs-attention',
				attention: makeAttention({ running: 2, awaitingDecision: 1 }),
			});
			const base = makeRunRow(run);
			const row = {
				...base,
				sortable: { ...base.sortable, chat: { ...base.sortable.chat, approvals: 1 } },
			};
			const view = render(SidebarWorkflowRunItemHost, {
				row,
				layout,
				currentTime: new Date('2025-01-01T03:00:00.000Z'),
			});
			const slot = view.container.querySelector<HTMLElement>(
				'[data-slot="sidebar-workflow-run-status-slot"]',
			)!;
			expect(slot).toBeTruthy();
			expect(slot.className).toContain('col-start-3');
			expect(slot.className).toContain('gap-1.5');
			expect(slot.querySelector('[data-slot="sidebar-chat-timestamp-badge"]')).toBeNull();

			const decision = slot.querySelector('[data-sidebar-workflow-attention="awaitingDecision"]')!;
			expect(
				view.container.querySelectorAll('[data-sidebar-workflow-attention="awaitingDecision"]'),
			).toHaveLength(1);
			expect(slot.querySelectorAll('.lucide-circle-alert')).toHaveLength(1);
			expect(slot.querySelectorAll('svg')).toHaveLength(2);
			expect(decision.querySelector('svg')?.getAttribute('class')).toContain('lucide-circle-alert');
			expect(decision.querySelector('svg')?.getAttribute('class')).toContain(
				'size-3.5 text-status-warning',
			);
			expect(decision.querySelector('span[aria-hidden="true"]')?.textContent).toBe('2');
			expect(decision.querySelector('.sr-only')?.textContent).toBe('1 awaiting decision');
			expect(decision.getAttribute('title')).toBe(
				'1 awaiting decision · Agent chats awaiting approval (1)',
			);

			const triangle = slot.querySelector('.lucide-triangle-alert')!;
			expect(triangle).toBeTruthy();
			expect(triangle.parentElement?.querySelector('.sr-only')?.textContent).toBe(
				'Needs attention',
			);
			const approvals = slot.querySelector('[data-sidebar-workflow-attention="approvals"]')!;
			expect(approvals.getAttribute('title')).toBe('Agent chats awaiting approval (1)');
			expect(approvals.textContent).toBe('Agent chats awaiting approval (1)');
			expect(approvals.querySelector('svg')).toBeNull();
			expect(view.container.querySelector('.lucide-shield-question')).toBeNull();
			expect(slot.querySelector('.chat-processing-spinner')).toBeNull();
			expect(slot.querySelector('[data-sidebar-workflow-attention="running"]')).toBeNull();
			expect(slot.textContent).toContain('2 running');
		},
	);

	it('uses one orange CircleAlert for child approvals with count only for multiple', () => {
		const rowFor = (approvals: number, awaitingDecision = 0) => {
			const run = makeRun({
				status: 'running',
				attention: makeAttention({ running: 1, awaitingDecision }),
			});
			const base = makeRunRow(run);
			return {
				...base,
				sortable: { ...base.sortable, chat: { ...base.sortable.chat, approvals } },
			};
		};
		const view = render(SidebarWorkflowRunItemHost, { row: rowFor(1) });
		const approvals = () =>
			view.container.querySelector('[data-sidebar-workflow-attention="approvals"]')!;

		expect(approvals().querySelectorAll('svg')).toHaveLength(1);
		expect(approvals().querySelector('svg')?.getAttribute('class')).toContain(
			'lucide-circle-alert',
		);
		expect(approvals().querySelector('svg')?.getAttribute('class')).toContain(
			'size-3.5 text-status-warning',
		);
		expect(approvals().querySelector('.lucide-shield-question')).toBeNull();
		expect(approvals().querySelector('span[aria-hidden="true"]')).toBeNull();
		expect(approvals().getAttribute('title')).toBe('Agent chats awaiting approval (1)');
		expect(approvals().querySelectorAll('.sr-only')).toHaveLength(1);
		expect(approvals().querySelector('.sr-only')?.textContent).toBe(
			'Agent chats awaiting approval (1)',
		);
		expect(view.container.querySelectorAll('.chat-processing-spinner')).toHaveLength(0);

		view.rerender({ row: rowFor(3) });
		expect(approvals().querySelector('span[aria-hidden="true"]')?.textContent).toBe('3');
		expect(approvals().getAttribute('title')).toBe('Agent chats awaiting approval (3)');

		view.rerender({ row: rowFor(0, 1) });
		const decision = view.container.querySelector(
			'[data-sidebar-workflow-attention="awaitingDecision"]',
		)!;
		expect(decision.querySelector('span[aria-hidden="true"]')).toBeNull();
		expect(decision.querySelector('svg')?.getAttribute('class')).toContain(
			'size-3.5 text-status-warning',
		);
		expect(decision.getAttribute('title')).toBe('1 awaiting decision');
		expect(approvals()).toBeNull();
	});

	it('keeps one sr-only Running label when approvals suppress the spinner on single-line', () => {
		const run = makeRun({ status: 'running', attention: makeAttention({ running: 0 }) });
		const base = makeRunRow(run);
		const view = render(SidebarWorkflowRunItemHost, {
			row: {
				...base,
				sortable: { ...base.sortable, chat: { ...base.sortable.chat, approvals: 1 } },
			},
			layout: 'single-line',
		});
		const slot = view.container.querySelector<HTMLElement>(
			'[data-slot="sidebar-workflow-run-status-slot"]',
		)!;
		expect(slot.querySelector('.chat-processing-spinner')).toBeNull();
		expect(slot.querySelector('[data-sidebar-workflow-attention="running"]')).toBeNull();
		expect(slot.querySelector('[data-sidebar-workflow-attention="approvals"]')).not.toBeNull();
		expect(
			Array.from(slot.querySelectorAll('.sr-only')).filter(
				(span) => span.textContent === 'Running',
			),
		).toHaveLength(1);
	});

	it('shows one running spinner with visible count only for multiple operations and no approvals', () => {
		const run = makeRun({ status: 'running', attention: makeAttention({ running: 3 }) });
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(run),
			currentTime: new Date('2025-01-01T03:00:00.000Z'),
		});
		const slot = view.container.querySelector<HTMLElement>(
			'[data-slot="sidebar-workflow-run-status-slot"]',
		)!;
		expect(view.container.querySelectorAll('.chat-processing-spinner')).toHaveLength(1);
		const running = slot.querySelector('[data-sidebar-workflow-attention="running"]')!;
		expect(running.getAttribute('title')).toBe('3 running');
		expect(running.querySelector('.sr-only')?.textContent).toBe('3 running');
		expect(
			running.querySelector('span[aria-hidden="true"]:not(.chat-processing-spinner)')?.textContent,
		).toBe('3');
		expect(slot.querySelector('[data-slot="sidebar-chat-timestamp-badge"]')).toBeNull();

		view.rerender({
			row: makeRunRow(makeRun({ status: 'running', attention: makeAttention({ running: 1 }) })),
			currentTime: new Date('2025-01-01T03:00:00.000Z'),
		});
		const single = slot.querySelector('[data-sidebar-workflow-attention="running"]')!;
		expect(
			single.querySelector('span[aria-hidden="true"]:not(.chat-processing-spinner)'),
		).toBeNull();
		expect(single.querySelector('.sr-only')?.textContent).toBe('1 running');
		expect(slot.querySelectorAll('.chat-processing-spinner')).toHaveLength(1);
	});

	it.each([
		['completed', 'lucide-circle-check', 'text-status-success-foreground'],
		['failed', 'lucide-circle-x', ''],
		['stopped', 'lucide-circle-stop', ''],
		['abandoned', 'lucide-ban', ''],
	] as const)(
		'keeps %s icon after title with timestamp on the right',
		(status, iconClass, tone) => {
			const view = render(SidebarWorkflowRunItemHost, {
				row: makeRunRow(makeRun({ status })),
				currentTime: new Date('2025-01-01T03:00:00.000Z'),
			});
			const titleBadges = view.container.querySelector<HTMLElement>(
				'[data-slot="sidebar-workflow-run-title"] > span',
			)!;
			const slot = view.container.querySelector<HTMLElement>(
				'[data-slot="sidebar-workflow-run-status-slot"]',
			)!;
			const icon = titleBadges.querySelector('svg')!;
			expect(icon.getAttribute('class')).toContain(iconClass);
			if (tone) expect(icon.getAttribute('class')).toContain(tone);
			expect(slot.contains(icon)).toBe(false);
			expect(slot.querySelector('[data-slot="sidebar-chat-timestamp-badge"]')).toBeTruthy();
		},
	);

	it('keeps status slot static on mobile without hover hiding', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(
				makeRun({ status: 'awaiting-decision', attention: makeAttention({ awaitingDecision: 1 }) }),
			),
			isMobile: true,
		});
		const slot = view.container.querySelector<HTMLElement>(
			'[data-slot="sidebar-workflow-run-status-slot"]',
		)!;
		expect(slot.className).not.toContain('group-hover');
		expect(
			slot.querySelector('[data-sidebar-workflow-attention="awaitingDecision"]'),
		).not.toBeNull();
	});

	it.each([false, true])(
		'passes contextmenu to onContextMenu on both desktop and mobile (isMobile=%s)',
		async (isMobile) => {
			const onContextMenu = vi.fn((event: MouseEvent) => event.preventDefault());
			const controls: SidebarWorkflowControls = {
				runs: [],
				runsAvailable: true,
				toggle: vi.fn(),
				openRun: vi.fn(),
				openChat: vi.fn(),
				chatTitle: () => '',
				refresh: vi.fn(),
			};
			const view = render(SidebarWorkflowRunItem, {
				row: makeRunRow(),
				controls,
				layout: 'single-line',
				isMobile,
				listWidth: 360,
				onContextMenu,
			});
			const runButton = view.container.querySelector<HTMLButtonElement>(
				'[data-sidebar-workflow-run="run-1"]',
			)!;

			expect(await fireEvent.contextMenu(runButton, { clientX: 60, clientY: 20 })).toBe(false);
			expect(onContextMenu).toHaveBeenCalledTimes(1);
			expect(controls.openRun).not.toHaveBeenCalled();
		},
	);
});

describe('mobile workflow run menu trigger', () => {
	let originalElementsFromPoint: PropertyDescriptor | undefined;

	beforeEach(() => {
		originalElementsFromPoint = Object.getOwnPropertyDescriptor(document, 'elementsFromPoint');
		if (!document.elementsFromPoint) {
			Object.defineProperty(document, 'elementsFromPoint', {
				configurable: true,
				value: () => [],
			});
		}
		vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(360);
		vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (
			this: HTMLElement,
		) {
			return this.dataset.testid === 'virtual-sidebar-viewport'
				? Number.parseFloat(this.style.height) || 640
				: 48;
		});
		vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
			this: HTMLElement,
		) {
			const height =
				this.dataset.testid === 'virtual-sidebar-viewport'
					? Number.parseFloat(this.style.height) || 640
					: 48;
			return new DOMRect(0, 0, 360, height);
		});
	});

	afterEach(() => {
		cleanup();
		vi.restoreAllMocks();
		if (originalElementsFromPoint) {
			Object.defineProperty(document, 'elementsFromPoint', originalElementsFromPoint);
		} else {
			Reflect.deleteProperty(document, 'elementsFromPoint');
		}
		originalElementsFromPoint = undefined;
	});

	async function renderMobileRun() {
		const view = render(SidebarVirtualSortableChatListHost, {
			rows: [makeRunRow(makeRun({ status: 'completed', hasUnresolvedAttempts: false }))],
			workflowControls: {
				runs: [],
				runsAvailable: true,
				toggle: vi.fn(),
				openRun: vi.fn(),
				openChat: vi.fn(),
				chatTitle: () => '',
				refresh: vi.fn(),
			} satisfies SidebarWorkflowControls,
			isMobile: true,
			displayOptions: { chatItemLayout: 'single-line' },
		});
		await tick();
		const trigger = document.querySelector<HTMLElement>('[data-sidebar-run-menu="run-1"]')!;
		expect(trigger).not.toBeNull();
		return { view, trigger };
	}

	it('toggles the mobile run menu closed on a second click', async () => {
		const { trigger } = await renderMobileRun();

		await fireEvent.click(trigger);
		await screen.findByRole('menu');
		expect(trigger.getAttribute('aria-expanded')).toBe('true');

		await fireEvent.click(trigger);
		await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'));
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	});

	it('toggles the mobile run menu closed on a second touch tap', async () => {
		const { trigger } = await renderMobileRun();

		await fireEvent.pointerDown(trigger, { pointerType: 'touch', button: 0 });
		await fireEvent.pointerUp(trigger, { pointerType: 'touch', button: 0 });
		await screen.findByRole('menu');
		expect(trigger.getAttribute('aria-expanded')).toBe('true');

		await fireEvent.pointerDown(trigger, { pointerType: 'touch', button: 0 });
		await fireEvent.pointerUp(trigger, { pointerType: 'touch', button: 0 });
		await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'));
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	});

	it('opens the mobile run menu with ArrowDown on the focused ellipsis trigger', async () => {
		const { trigger } = await renderMobileRun();
		trigger.focus();

		await fireEvent.keyDown(trigger, { key: 'ArrowDown' });

		await screen.findByRole('menu');
		expect(trigger.getAttribute('aria-expanded')).toBe('true');
	});

	it('opens the menu at the cursor on mobile row right-click without shifting the ellipsis trigger', async () => {
		const { trigger } = await renderMobileRun();
		const rowButton = document.querySelector<HTMLElement>('[data-sidebar-workflow-run="run-1"]')!;
		const inFlowWrapper = trigger.parentElement!;
		const itemEl = inFlowWrapper.parentElement!;
		expect(inFlowWrapper.classList.contains('flex')).toBe(true);
		expect(itemEl.contains(rowButton)).toBe(true);
		itemEl.getBoundingClientRect = () => new DOMRect(20, 30, 360, 48);
		const triggerRect = new DOMRect(336, 30, 44, 48);
		trigger.getBoundingClientRect = () => triggerRect;
		const triggerClass = trigger.className;
		const wrapperClass = inFlowWrapper.className;
		const cursorAnchor = itemEl.querySelector<HTMLElement>(':scope > div[aria-hidden="true"]')!;
		expect(cursorAnchor).not.toBeNull();
		const cursorAnchorRect = vi.fn(() => new DOMRect(120, 60, 1, 1));
		cursorAnchor.getBoundingClientRect = cursorAnchorRect;

		expect(await fireEvent.contextMenu(rowButton, { clientX: 120, clientY: 60 })).toBe(false);
		await screen.findByRole('menu');

		expect(cursorAnchor.classList.contains('absolute')).toBe(true);
		expect(cursorAnchor.classList.contains('pointer-events-none')).toBe(true);
		expect(cursorAnchor.style.left).toBe('100px');
		expect(cursorAnchor.style.top).toBe('30px');
		await waitFor(() => expect(cursorAnchorRect).toHaveBeenCalled());

		expect(document.querySelector('[data-slot="dropdown-menu-trigger"]')).toBe(trigger);
		expect(trigger.getAttribute('aria-expanded')).toBe('true');
		expect(trigger.parentElement).toBe(inFlowWrapper);
		expect(inFlowWrapper.className).toBe(wrapperClass);
		expect(inFlowWrapper.classList.contains('absolute')).toBe(false);
		expect(trigger.className).toBe(triggerClass);
		expect(trigger.getBoundingClientRect()).toBe(triggerRect);
		expect(trigger.tabIndex).toBe(0);
		expect(trigger.querySelector('svg')).not.toBeNull();
	});
});
