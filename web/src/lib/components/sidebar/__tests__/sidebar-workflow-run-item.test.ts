import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import type {
	WorkflowSidebarAttention,
	WorkflowSidebarRun,
} from '$shared/workflow-types';
import type {
	SidebarVirtualWorkflowBandRow,
	SidebarVirtualWorkflowGroupRow,
	SidebarVirtualWorkflowRunRow,
} from '$lib/sidebar/display/sidebar-virtual-chat-list';
import SidebarWorkflowRunItemHost from './SidebarWorkflowRunItemHost.svelte';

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
		...overrides,
	};
}

function makeAttention(overrides: Partial<WorkflowSidebarAttention> = {}): WorkflowSidebarAttention {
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

function makeGroupRow(
	overrides: Partial<SidebarVirtualWorkflowGroupRow> = {},
): SidebarVirtualWorkflowGroupRow {
	return {
		type: 'workflow-group',
		key: 'run-group:definition-1:schedule:schedule-1',
		depth: 0,
		name: 'Nightly release checks',
		count: 3,
		isCollapsed: true,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		...overrides,
	};
}

function makeBandRow(
	overrides: Partial<SidebarVirtualWorkflowBandRow> = {},
): SidebarVirtualWorkflowBandRow {
	return {
		type: 'workflow-band',
		key: 'workflow-band',
		depth: 0,
		count: 4,
		isCollapsed: false,
		containsChat: () => false,
		...overrides,
	};
}

describe('SidebarWorkflowRunItem', () => {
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

		const root = view.container.querySelector<HTMLElement>('[data-sidebar-workflow-key="run:run-1"]');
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
		expect(
			runButton?.querySelector('[data-sidebar-workflow-status="running"]')?.textContent,
		).toBe('Running');
		expect(
			runButton?.querySelector('[data-sidebar-workflow-origin="manual"]')?.textContent,
		).toBe('Manual');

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

		const disclosure = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-disclosure="run:run-1"]',
		);
		expect(disclosure).not.toBeNull();
		expect(disclosure?.getAttribute('aria-expanded')).toBe('true');
		expect(disclosure?.getAttribute('aria-label')).toBe('Collapse run Release check');

		await fireEvent.click(runButton!);
		expect(onOpenRun).toHaveBeenCalledWith('run-1');
		await fireEvent.click(disclosure!);
		expect(onToggle).toHaveBeenCalledWith('run:run-1');

		await fireEvent.keyDown(disclosure!, { key: 'ArrowLeft' });
		expect(onToggle).toHaveBeenCalledTimes(2);
		await fireEvent.keyDown(disclosure!, { key: 'ArrowRight' });
		expect(onToggle).toHaveBeenCalledTimes(2);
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
		const badge = view.container.querySelector('[data-sidebar-workflow-attention="awaitingDecision"]');
		expect(badge?.textContent).toContain('2 awaiting decision');
		expect(view.container.querySelector('[data-sidebar-workflow-attention="running"]')?.textContent).toContain(
			'1 running',
		);
	});

	it('handles collapsed disclosure keyboard and pointer activation', async () => {
		const onToggle = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun(), { isCollapsed: true }),
			onToggle,
		});
		const disclosure = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-disclosure="run:run-1"]',
		);
		expect(disclosure?.getAttribute('aria-expanded')).toBe('false');
		expect(disclosure?.getAttribute('aria-label')).toBe('Expand run Release check');

		await fireEvent.keyDown(disclosure!, { key: 'ArrowLeft' });
		expect(onToggle).not.toHaveBeenCalled();
		await fireEvent.keyDown(disclosure!, { key: 'ArrowRight' });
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
		const inline = Array.from(
			view.container.querySelectorAll('[data-sidebar-workflow-jump-chat]'),
		);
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
		expect(screen.getAllByRole('menuitem')[0]?.getAttribute('data-sidebar-workflow-jump-chat')).toBe(
			'chat-2',
		);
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
		expect(items[1]?.textContent).toContain(
			`Operation ${longOperationId}, attempt 2, 1 confirmed`,
		);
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
		expect(
			ownedSpans.map((span) => span.getAttribute('data-sidebar-workflow-owned-link')),
		).toEqual(['chat-owned', 'chat-delegated']);
		expect(ownedSpans[0]?.textContent).toBe(
			'Linked chat Owned chat, Operation op-owned, attempt 2, 1 confirmed',
		);
		expect(runButton?.textContent).toContain(
			'Linked chat Owned chat, Operation op-owned, attempt 2, 1 confirmed',
		);
		expect(runButton?.textContent).not.toContain('attempt 2 of 1');
		expect(view.container.querySelectorAll('button')).toHaveLength(3);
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
		expect(menuItems[0]?.textContent).toContain(
			'Operation op-0, attempt 1, 40 confirmed',
		);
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

	it('marks truncated links, draft tests and stale data without hiding status', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(
				makeRun({
					status: 'completed',
					definitionId: undefined,
					linksTruncated: true,
					origin: { kind: 'schedule', scheduleId: 'schedule-1', slotUtc: '2025-01-01T00:00:00.000Z' },
				}),
			),
			layout: 'detailed',
			stale: true,
		});
		const root = view.container.querySelector('[data-sidebar-workflow-key="run:run-1"]');
		expect(root?.getAttribute('data-sidebar-workflow-stale')).toBe('true');
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton?.textContent).toContain('Completed');
		expect(runButton?.textContent).toContain('Scheduled');
		expect(runButton?.textContent).toContain('Draft test');
		expect(runButton?.textContent).toContain('More steps in run');
		expect(runButton?.textContent).toContain('Outdated');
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
			stale: true,
		});
		const runButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-run="run-1"]',
		);
		expect(runButton?.querySelector('[data-slot="sidebar-workflow-run-meta"]')).toBeNull();
		expect(runButton?.textContent).toContain('Needs attention');
		expect(runButton?.textContent).toContain('Manual');
		expect(runButton?.textContent).toContain('Draft test');
		expect(runButton?.textContent).toContain('More steps in run');
		expect(runButton?.textContent).toContain('Outdated');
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

	it('renders workflow group rows with disclosure, count and child attention', async () => {
		const onToggle = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeGroupRow({ count: 4, unread: 2, processing: 1, selected: true }),
			onToggle,
		});
		const root = view.container.querySelector<HTMLElement>(
			'[data-sidebar-workflow-key="run-group:definition-1:schedule:schedule-1"]',
		);
		expect(root?.getAttribute('data-sidebar-workflow-row')).toBe('workflow-group');
		expect(root?.getAttribute('data-sidebar-workflow-selected')).toBe('true');
		expect(view.container.querySelector('[data-sidebar-workflow-run]')).toBeNull();

		const groupButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-group="run-group:definition-1:schedule:schedule-1"]',
		);
		expect(groupButton?.getAttribute('aria-expanded')).toBe('false');
		expect(groupButton?.getAttribute('aria-label')).toBe('Expand run group Nightly release checks');
		expect(groupButton?.getAttribute('aria-current')).toBe('true');
		expect(groupButton?.textContent).toContain('Nightly release checks');
		expect(groupButton?.textContent).toContain('4 runs');
		expect(groupButton?.textContent).toContain('1 working');
		expect(groupButton?.textContent).toContain('2 unread');

		await fireEvent.click(groupButton!);
		expect(onToggle).toHaveBeenCalledWith('run-group:definition-1:schedule:schedule-1');
		await fireEvent.keyDown(groupButton!, { key: 'ArrowRight' });
		expect(onToggle).toHaveBeenCalledTimes(2);
	});

	it('renders expanded workflow groups with collapse labels', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeGroupRow({ isCollapsed: false }),
		});
		const groupButton = view.container.querySelector('[data-sidebar-workflow-group]');
		expect(groupButton?.getAttribute('aria-expanded')).toBe('true');
		expect(groupButton?.getAttribute('aria-label')).toBe(
			'Collapse run group Nightly release checks',
		);
	});

	it('renders the runs band with disclosure, stale, retry and library actions', async () => {
		const onToggle = vi.fn();
		const onRetry = vi.fn();
		const onOpenLibrary = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeBandRow({ count: 5, isCollapsed: false }),
			loading: true,
			failed: true,
			stale: true,
			hasMoreTerminal: true,
			onToggle,
			onRetry,
			onOpenLibrary,
		});
		const root = view.container.querySelector<HTMLElement>(
			'[data-sidebar-workflow-key="workflow-band"]',
		);
		expect(root?.getAttribute('data-sidebar-workflow-row')).toBe('workflow-band');
		expect(root?.getAttribute('aria-busy')).toBe('true');
		expect(root?.getAttribute('data-sidebar-workflow-stale')).toBe('true');

		const bandButton = view.container.querySelector<HTMLButtonElement>(
			'[data-sidebar-workflow-band="workflow-band"]',
		);
		expect(bandButton?.getAttribute('aria-expanded')).toBe('true');
		expect(bandButton?.getAttribute('aria-label')).toBe('Collapse runs');
		expect(bandButton?.textContent).toContain('Runs');
		expect(bandButton?.textContent).toContain('5 runs');
		expect(bandButton?.textContent).toContain('Outdated');

		await fireEvent.click(bandButton!);
		expect(onToggle).toHaveBeenCalledWith('workflow-band');
		await fireEvent.keyDown(bandButton!, { key: 'ArrowLeft' });
		expect(onToggle).toHaveBeenCalledTimes(2);
		await fireEvent.keyDown(bandButton!, { key: 'ArrowRight' });
		expect(onToggle).toHaveBeenCalledTimes(2);

		await fireEvent.click(view.container.querySelector('[data-sidebar-workflow-retry]')!);
		expect(onRetry).toHaveBeenCalledTimes(1);
		await fireEvent.click(view.container.querySelector('[data-sidebar-workflow-library-link]')!);
		expect(onOpenLibrary).toHaveBeenCalledTimes(1);
	});

	it('updates the collapsed band count and accessible name as runs need attention and resolve', async () => {
		const row = makeBandRow({ isCollapsed: true });
		const view = render(SidebarWorkflowRunItemHost, { row });
		const button = screen.getByRole('button', { name: 'Expand runs' });
		const badge = () => button.querySelector('[data-sidebar-workflow-band-attention]');
		expect(badge()).toBeNull();
		await view.rerender({ row: { ...row, actionableCount: 2 }, stale: true });
		expect(screen.getByRole('button', { name: 'Expand runs, Runs needing attention (2)' })).toBe(button);
		expect(badge()?.textContent?.trim()).toBe('2');
		expect(button.textContent).toContain('Outdated');
		expect(button.getAttribute('aria-expanded')).toBe('false');
		await view.rerender({ row, stale: false });
		expect(badge()).toBeNull();
		expect(screen.getByRole('button', { name: 'Expand runs' })).toBe(button);
	});

	it('omits band retry and library actions when unavailable and shows expand label', () => {
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeBandRow({ isCollapsed: true }),
		});
		const bandButton = view.container.querySelector('[data-sidebar-workflow-band]');
		expect(bandButton?.getAttribute('aria-expanded')).toBe('false');
		expect(bandButton?.getAttribute('aria-label')).toBe('Expand runs');
		expect(view.container.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(view.container.querySelector('[data-sidebar-workflow-library-link]')).toBeNull();
		expect(view.container.querySelector('[data-sidebar-workflow-key="workflow-band"]')?.getAttribute('aria-busy')).toBeNull();
	});

	it('disables disclosure buttons and arrow handling while search forces rows open', async () => {
		const onToggle = vi.fn();
		const view = render(SidebarWorkflowRunItemHost, {
			row: makeRunRow(makeRun(), { searchForcedOpen: true }),
			onToggle,
		});
		const runDisclosure = () =>
			view.container.querySelector<HTMLButtonElement>('[data-sidebar-workflow-disclosure]');
		expect(runDisclosure()?.disabled).toBe(true);
		expect(runDisclosure()?.getAttribute('aria-disabled')).toBe('true');
		expect(runDisclosure()?.getAttribute('aria-expanded')).toBe('true');
		await fireEvent.click(runDisclosure()!);
		await fireEvent.keyDown(runDisclosure()!, { key: 'ArrowLeft' });
		await fireEvent.keyDown(runDisclosure()!, { key: 'ArrowRight' });
		expect(onToggle).not.toHaveBeenCalled();

		await view.rerender({
			row: makeGroupRow({ searchForcedOpen: true, isCollapsed: false }),
			onToggle,
		});
		const groupButton = () =>
			view.container.querySelector<HTMLButtonElement>('[data-sidebar-workflow-group]');
		expect(groupButton()?.disabled).toBe(true);
		expect(groupButton()?.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(groupButton()!);
		await fireEvent.keyDown(groupButton()!, { key: 'ArrowLeft' });
		expect(onToggle).not.toHaveBeenCalled();

		await view.rerender({
			row: makeBandRow({ searchForcedOpen: true, isCollapsed: false }),
			onToggle,
		});
		const bandButton = () =>
			view.container.querySelector<HTMLButtonElement>('[data-sidebar-workflow-band]');
		expect(bandButton()?.disabled).toBe(true);
		expect(bandButton()?.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(bandButton()!);
		await fireEvent.keyDown(bandButton()!, { key: 'ArrowLeft' });
		expect(onToggle).not.toHaveBeenCalled();

		await view.rerender({
			row: makeRunRow(makeRun(), { isCollapsed: false }),
			onToggle,
		});
		const normalDisclosure = () =>
			view.container.querySelector<HTMLButtonElement>('[data-sidebar-workflow-disclosure]');
		expect(normalDisclosure()?.disabled).toBe(false);
		expect(normalDisclosure()?.getAttribute('aria-disabled')).toBeNull();
		await fireEvent.click(normalDisclosure()!);
		expect(onToggle).toHaveBeenCalledWith('run:run-1');
		await fireEvent.keyDown(normalDisclosure()!, { key: 'ArrowLeft' });
		expect(onToggle).toHaveBeenCalledTimes(2);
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
});
