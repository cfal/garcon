import { RETRY_DEBOUNCE_MS } from '$lib/components/shared/retry-button-state.svelte.js';
import { sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { togglePinned } from '$lib/api/chats';
import { archiveWorkflowRun, deleteWorkflowRun } from '$lib/api/workflows';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { SidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
import { chat as sidebarChat } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import SidebarChatListHost from './SidebarChatListHost.svelte';
import SidebarHost from './SidebarHost.svelte';

vi.mock('$lib/api/chats', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/chats')>()),
	togglePinned: vi.fn(),
}));
vi.mock('$lib/api/workflows', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/workflows')>()),
	archiveWorkflowRun: vi.fn(),
	deleteWorkflowRun: vi.fn(),
}));
vi.mock('$lib/paraglide/messages.js', async (importOriginal) => {
	const original = await importOriginal<typeof import('$lib/paraglide/messages.js')>();
	return {
		...original,
		sidebar_run_menu: () => 'Run actions',
		sidebar_run_owned_count: ({ count }: { count: number }) => `Chats to delete (${count})`,
		sidebar_run_membership_changed: () => 'Review the new list.',
		sidebar_workflow_filter_no_matches: () => 'No matching chats or workflow runs',
	};
});

interface ControlsFixture {
	controls: SidebarWorkflowControls;
	calls: {
		toggle: ReturnType<typeof vi.fn>;
		openRun: ReturnType<typeof vi.fn>;
		openChat: ReturnType<typeof vi.fn>;
		refresh: ReturnType<typeof vi.fn>;
	};
}

function makeControls(): ControlsFixture {
	const calls = {
		toggle: vi.fn(),
		openRun: vi.fn(),
		openChat: vi.fn(),
		refresh: vi.fn(),
	};
	const controls: SidebarWorkflowControls = {
		runs: [],
		runsAvailable: true,
		toggle: calls.toggle,
		openRun: calls.openRun,
		openChat: calls.openChat,
		chatTitle: (chatId) => `Chat ${chatId}`,
		refresh: calls.refresh,
	};
	return { controls, calls };
}

function makeChat(index: number): ChatSessionRecord {
	return {
		id: `chat-${index}`,
		projectPath: '/tmp/project',
		orderGroup: 'normal',
		title: `Chat ${index}`,
		agentId: 'claude',
		model: 'sonnet',
		permissionMode: 'default',
		thinkingMode: 'low',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: '2025-01-01T00:00:00.000Z',
		lastActivityAt: '2025-01-01T00:00:00.000Z',
		lastReadAt: '2025-01-01T00:00:00.000Z',
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'draft',
		lastMessage: `Chat ${index} preview`,
		tags: [],
		firstMessage: `Chat ${index} first`,
		parentChatId: null,
		lineage: null,
		agentOwnershipEpoch: null,
	};
}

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
		hasUnresolvedAttempts: false,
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

function makeRunRow(
	overrides: Partial<SidebarVirtualWorkflowRunRow> = {},
): SidebarVirtualWorkflowRunRow {
	return {
		type: 'workflow-run',
		sortable: sortableRun(makeRun()),
		key: 'run:run-1',
		depth: 0,
		run: makeRun(),
		isCollapsed: true,
		collapsible: true,
		containsChat: () => false,
		unread: 0,
		processing: 0,
		selected: false,
		jumpChatIds: [],
		...overrides,
	};
}

function makeProjection(rows: SidebarVirtualWorkflowRunRow[]): SidebarChatListProjection {
	return {
		rowModel: {
			rows,
			visibleChatIds: [],
			matchingChatIds: [],
			actionableChatIds: [],
		},
	};
}

function makeUnreadChat(id: string): ChatSessionRecord {
	return sidebarChat(id, {
		title: `Chat ${id}`,
		isUnread: true,
		lastActivityAt: '2026-01-01T00:00:00.000Z',
	});
}

async function openActionsMenu(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
	await screen.findByRole('menuitem', { name: 'Mark all as read' });
}

afterEach(cleanup);

describe('sidebar workflow controls', () => {
	it('keeps the sidebar actions menu available without type tabs', async () => {
		const { controls } = makeControls();
		render(SidebarHost, {
			props: { chats: [], workflowControls: controls, autoLoadSavedSearches: false },
		});
		expect(screen.queryByRole('radio')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		expect(await screen.findByRole('menuitem', { name: 'Workflows' })).toBeTruthy();
	});

	it('keeps reorder available with workflows', async () => {
		const { controls } = makeControls();
		const view = render(SidebarHost, {
			props: {
				chats: [makeChat(1)],
				workflowControls: controls,
				autoLoadSavedSearches: false,
			},
		});
		await fireEvent.click(screen.getByRole('button', { name: 'More actions' }));
		await screen.findByRole('menuitem', { name: 'Workflows' });
		const reorder = screen.queryByRole('menuitem', { name: 'Reorder chats' });
		expect(reorder).toBeTruthy();
		view.unmount();
	});
});

describe('sidebar workflow list states', () => {
	it('renders a run-only workspace without chats', () => {
		const { controls } = makeControls();
		const row = makeRunRow();
		render(SidebarChatListHost, {
			props: {
				chats: [],
				workflowControls: controls,
				projection: makeProjection([row]),
			},
		});
		expect(screen.queryByText('No chats yet')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-run="run-1"]')).toBeTruthy();
		expect(screen.getByText('Release check')).toBeTruthy();
	});

	it('keeps a run visible for an active search result', () => {
		const { controls } = makeControls();
		render(SidebarChatListHost, {
			props: {
				chats: [],
				searchFilter: 'release',
				workflowControls: controls,
				projection: makeProjection([makeRunRow()]),
			},
		});
		expect(screen.queryByText('No matching chats or workflow runs')).toBeNull();
		expect(screen.getByText('Release check')).toBeTruthy();
	});

	it('uses one initial loading state for an empty unified roster', () => {
		const { controls } = makeControls();
		render(SidebarChatListHost, {
			props: { chats: [], isLoading: true, workflowControls: controls },
		});
		expect(screen.getByText('Loading chats...')).toBeTruthy();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
	});

	it('uses the shared loading status instead of showing a false empty roster', () => {
		const { controls } = makeControls();
		render(SidebarChatListHost, {
			props: {
				chats: [],
				workflowControls: controls,
				chatListStatus: 'loading',
			},
		});
		expect(screen.getByText('Loading chats...')).toBeTruthy();
		expect(screen.queryByText('No chats yet')).toBeNull();
	});

	it('keeps visible rows usable during loading without a workflow status strip', () => {
		const { controls } = makeControls();
		render(SidebarChatListHost, {
			props: {
				chats: [makeChat(1)],
				isLoading: true,
				workflowControls: controls,
			},
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		expect(screen.queryByText('Loading chats...')).toBeNull();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
	});

	it('shows a failed-list retry instead of false empty search states', async () => {
		const { controls } = makeControls();
		const onRetry = vi.fn();
		render(SidebarChatListHost, {
			props: {
				chats: [],
				searchFilter: 'zzz',
				workflowControls: controls,
				chatListStatus: 'error',
				chatListError: 'Workflow storage unavailable',
				onRetry,
			},
		});
		const alert = screen.getByRole('alert');
		expect(alert.getAttribute('data-slot')).toBe('sidebar-list-status');
		expect(alert.getAttribute('data-sidebar-list-status')).toBe('failed');
		expect(alert.classList).toContain('min-h-full');
		expect(alert.classList).not.toContain('h-full');
		expect(alert.classList).toContain('pb-[calc(1rem+env(safe-area-inset-bottom,0px))]');
		expect(alert.textContent).toContain('Workflow storage unavailable');
		expect(screen.queryByText('No chats yet')).toBeNull();
		expect(screen.queryByText('No matching chats or workflow runs')).toBeNull();
		await fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
		expect(onRetry).toHaveBeenCalledOnce();
	});

	it('keeps stale rows visible with a persistent quiet-refresh failure and retry', async () => {
		const { controls } = makeControls();
		const onRetry = vi.fn();
		render(SidebarHost, {
			props: {
				chats: [makeChat(1)],
				workflowControls: controls,
				chatListStatus: 'ready',
				chatListError: 'Quiet refresh failed',
				onRetry,
				autoLoadSavedSearches: false,
			},
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		const alert = screen.getByRole('alert');
		expect(alert.textContent).toContain('Quiet refresh failed');
		await fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
		expect(onRetry).toHaveBeenCalledOnce();
	});

	it.each([false, true])('allows replacing a hung list retry with populated rows %s', async populated => {
		const { controls } = makeControls();
		const onRetry = vi.fn();
		const view = render(SidebarHost, {
			props: {
				chats: populated ? [makeChat(1)] : [],
				workflowControls: controls,
				chatListStatus: populated ? 'ready' : 'error',
				chatListError: 'Refresh failed',
				autoLoadSavedSearches: false,
				onRetry,
			},
		});
		vi.useFakeTimers();
		try {
			await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
			await view.rerender({ isLoading: true, chatListStatus: populated ? 'ready' : 'loading' });
			expect(screen.getByRole('alert').textContent).toContain('Refresh failed');
			if (populated) {
				expect(screen.getByText('Chat 1')).toBeTruthy();
				await view.rerender({ chats: [] });
				expect(screen.queryByText('Chat 1')).toBeNull();
			}
			const button = screen.getByRole('button', { name: 'Retrying...' });
			expect(button.getAttribute('aria-busy')).toBe('true');
			await vi.advanceTimersByTimeAsync(RETRY_DEBOUNCE_MS - 1);
			expect(button).toHaveProperty('disabled', true);
			await vi.advanceTimersByTimeAsync(1);
			expect(button).toHaveProperty('disabled', false);
			await fireEvent.click(button);
			expect(onRetry).toHaveBeenCalledTimes(2);
			expect(button).toHaveProperty('disabled', true);
		} finally {
			vi.useRealTimers();
		}
	});

	it('keeps quiet-refresh retry outside the scroll viewport without changing its offset', async () => {
		const { controls } = makeControls();
		const onRetry = vi.fn();
		const chats = Array.from({ length: 40 }, (_, index) => makeChat(index));
		const view = render(SidebarHost, {
			props: {
				chats,
				workflowControls: controls,
				chatListStatus: 'ready',
				onRetry,
				sidebarGroupingFields: [],
				autoLoadSavedSearches: false,
			},
		});
		const viewport = view.container.querySelector<HTMLElement>(
			'[data-slot="scroll-area-viewport"]',
		)!;
		const scrollArea = view.container.querySelector('[data-slot="scroll-area"]');
		viewport.scrollTop = 320;
		await fireEvent.scroll(viewport);
		expect(viewport.scrollTop).toBe(320);

		await view.rerender({ chatListError: 'Quiet refresh failed' });

		const alert = screen.getByRole('alert');
		expect(alert.closest('[data-slot="scroll-area-viewport"]')).toBeNull();
		expect(alert.nextElementSibling).toBe(scrollArea);
		expect(viewport.scrollTop).toBe(320);
		await fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
		expect(onRetry).toHaveBeenCalledOnce();

		await view.rerender({ chatListError: null });
		expect(screen.queryByRole('alert')).toBeNull();
		expect(viewport.scrollTop).toBe(320);
	});

	it('keeps ordinary chat creation available in an empty ready roster', async () => {
		const { controls } = makeControls();
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('No chats yet')).toBeTruthy();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('uses workflow-aware search empty states', () => {
		const { controls } = makeControls();
		render(SidebarChatListHost, {
			props: { chats: [], searchFilter: 'zzz', workflowControls: controls },
		});
		expect(screen.getByText('No matching chats or workflow runs')).toBeTruthy();
	});
});

describe('sidebar workflow mark all as read', () => {
	it('intersects unread chats with actionable chats', async () => {
		const chats = [makeUnreadChat('chat-a'), makeUnreadChat('chat-b')];
		const { controls } = makeControls();
		const onMarkChatsRead = vi.fn();
		const projection: SidebarChatListProjection = {
			rowModel: {
				rows: [],
				visibleChatIds: [],
				matchingChatIds: ['chat-a', 'chat-b'],
				actionableChatIds: ['chat-a'],
			},
		};
		render(SidebarHost, {
			props: {
				chats,
				projection,
				workflowControls: controls,
				onMarkChatsRead,
				autoLoadSavedSearches: false,
			},
		});
		await openActionsMenu();
		const item = screen.getByRole('menuitem', { name: 'Mark all as read' });
		expect(item.getAttribute('aria-disabled')).not.toBe('true');
		await fireEvent.click(item);
		expect(onMarkChatsRead).toHaveBeenCalledExactlyOnceWith(['chat-a']);
	});
});

describe('unified sidebar run menu', () => {
	afterEach(() => {
		vi.mocked(togglePinned).mockReset();
		vi.mocked(deleteWorkflowRun).mockReset();
		vi.mocked(archiveWorkflowRun).mockReset();
	});
	function renderRun(run: WorkflowSidebarRun, isMobile = false) {
		const { controls, calls } = makeControls();
		const error = vi.fn();
		const props = (next: WorkflowSidebarRun, visible = true) => ({
			chats: [sidebarChat('ordinary'), sidebarChat('moved', { parentChatId: 'ordinary' })],
			workflowControls: { ...controls, runs: [next] },
			projection: makeProjection(
				visible ? [makeRunRow({ run: next, sortable: sortableRun(next) })] : [],
			),
			autoLoadSavedSearches: false,
			notifications: { error },
			isMobile,
		});
		const view = render(SidebarHost, { props: props(run) });
		return {
			error,
			calls,
			update: (next: WorkflowSidebarRun, visible = true) => view.rerender(props(next, visible)),
		};
	}
	async function openAction(name: string) {
		await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name }));
		return screen.findByRole('button', { name });
	}
	it.each(['Pin', 'Unpin'])(
		'leaves %s refresh to the order event without retrying history',
		async (name) => {
			const run = makeRun({ status: 'completed', isPinned: name === 'Unpin' });
			const { calls, error } = renderRun(run);
			const result = Promise.withResolvers<Awaited<ReturnType<typeof togglePinned>>>();
			vi.mocked(togglePinned).mockReturnValueOnce(result.promise);
			const trigger = await screen.findByRole('button', { name: 'Run actions' });
			await fireEvent.click(trigger);
			await fireEvent.click(await screen.findByRole('menuitem', { name }));
			expect(togglePinned).toHaveBeenCalledExactlyOnceWith(run.runId);
			expect(trigger).toHaveProperty('disabled', true);
			result.resolve({ success: true, isPinned: !run.isPinned });
			await waitFor(() => expect(trigger).toHaveProperty('disabled', false));
			expect(calls.refresh).not.toHaveBeenCalled();
			expect(error).not.toHaveBeenCalled();
		},
	);

	it('closes right-click pin cleanly so the ellipsis trigger opens the menu again', async () => {
		const run = makeRun({ status: 'completed' });
		renderRun(run);
		vi.mocked(togglePinned).mockResolvedValueOnce({ success: true, isPinned: true });
		const action = document.querySelector<HTMLElement>('[data-sidebar-workflow-run]')!;
		expect(await fireEvent.contextMenu(action, { clientX: 40, clientY: 20 })).toBe(false);
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Pin' }));
		expect(togglePinned).toHaveBeenCalledExactlyOnceWith(run.runId);
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

		const trigger = screen.getByRole('button', { name: 'Run actions' });
		await waitFor(() => {
			expect(trigger.getAttribute('data-state')).toBe('closed');
			expect(trigger.getAttribute('tabindex')).toBe('0');
			expect(trigger).toHaveProperty('disabled', false);
		});
		await fireEvent.click(trigger);
		expect(await screen.findByRole('menuitem', { name: 'Pin' })).toBeTruthy();
	});

	it.each([false, true])(
		'prevents native right-click without opening a menu while a pin mutation is pending (mobile=%s)',
		async (isMobile) => {
			const run = makeRun({ status: 'completed' });
			renderRun(run, isMobile);
			const pending = Promise.withResolvers<{ success: boolean; isPinned: boolean }>();
			vi.mocked(togglePinned).mockReturnValueOnce(pending.promise);
			await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
			await fireEvent.click(await screen.findByRole('menuitem', { name: 'Pin' }));
			const trigger = screen.getByRole('button', { name: 'Run actions' });
			await waitFor(() => expect(trigger).toHaveProperty('disabled', true));

			const action = document.querySelector<HTMLElement>('[data-sidebar-workflow-run]')!;
			expect(await fireEvent.contextMenu(action, { clientX: 40, clientY: 20 })).toBe(false);
			expect(trigger.getAttribute('aria-expanded')).toBe('false');
			expect(trigger.getAttribute('data-state')).toBe('closed');
			pending.resolve({ success: true, isPinned: true });
			await waitFor(() => expect(trigger).toHaveProperty('disabled', false));
		},
	);

	it('reports a failed pin and refreshes history without replaying the toggle', async () => {
		const { calls, error } = renderRun(makeRun({ status: 'completed' }));
		vi.mocked(togglePinned).mockRejectedValueOnce(new Error('Lost response'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Pin' }));
		await waitFor(() => expect(error).toHaveBeenCalledWith('Lost response'));
		expect(calls.refresh).toHaveBeenCalledOnce();
		expect(togglePinned).toHaveBeenCalledOnce();
	});

	it.each([true, false])(
		'confirms exactly the owned chats including a moved descendant with direct parent present=%s',
		async (hasParent) => {
			const ownedChatIds = hasParent ? ['child', 'moved'] : ['moved'];
			const run = makeRun({
				status: 'completed',
				childChatIds: hasParent ? ['child'] : [],
				ownedChatIds,
				links: [{ chatId: 'ordinary', operationId: 'contact', attempt: 1, attemptCount: 1 }],
			});
			renderRun(run, true);
			const confirm = await openAction('Delete');
			expect(screen.getByRole('dialog', { name: 'Delete run' })).toBeTruthy();
			expect(confirm.classList.contains('workflow-button-destructive')).toBe(true);
			const list = screen.getByRole('list', { name: `Chats to delete (${ownedChatIds.length})` });
			expect(list.classList.contains('overflow-y-auto')).toBe(true);
			expect(within(list).getAllByRole('listitem')).toHaveLength(ownedChatIds.length);
			for (const id of ownedChatIds) {
				expect(within(list).getByText('Chat ' + id)).toBeTruthy();
				expect(within(list).getByText(id)).toBeTruthy();
			}
			expect(list.textContent).not.toContain('ordinary');
			expect(deleteWorkflowRun).not.toHaveBeenCalled();
			await fireEvent.click(confirm);
			await waitFor(() =>
				expect(deleteWorkflowRun).toHaveBeenCalledExactlyOnceWith({
					runId: run.runId,
					requestId: expect.any(String),
					expectedChildChatIds: ownedChatIds,
				}),
			);
		},
	);
	it('warns without an empty list for a leaf run and guards stale ownership', async () => {
		const run = makeRun({
			status: 'completed',
			childChatIds: ['ordinary'],
			ownedChatIds: [],
			links: [{ chatId: 'ordinary', operationId: 'contact', attempt: 1, attemptCount: 1 }],
		});
		const { update } = renderRun(run);
		await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
		const items = await screen.findAllByRole('menuitem');
		expect(items.filter((item) => item.textContent?.trim() === 'Delete')).toHaveLength(1);
		expect(screen.queryByRole('menuitem', { name: 'Delete run' })).toBeNull();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Delete' }));

		const dialog = await screen.findByRole('dialog', { name: 'Delete run' });
		expect(within(dialog).queryByRole('list')).toBeNull();
		expect(dialog.textContent).not.toContain('every chat listed below');
		expect(dialog.textContent).not.toContain('ordinary');
		expect(dialog.textContent).toContain(run.name);
		expect(dialog.textContent).toContain(run.runId);
		expect(dialog.textContent).toContain('This permanently deletes the run.');

		await update({ ...run, ownedChatIds: ['new-child'] });
		expect(await screen.findByRole('alert')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Delete' }).hasAttribute('disabled')).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
		expect(deleteWorkflowRun).not.toHaveBeenCalled();

		await update(run);
		expect(screen.getByRole('alert')).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Delete' }).hasAttribute('disabled')).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
		expect(deleteWorkflowRun).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		const nextConfirm = await openAction('Delete');
		expect(nextConfirm.hasAttribute('disabled')).toBe(false);
		expect(screen.queryByRole('alert')).toBeNull();
		await fireEvent.click(nextConfirm);
		await waitFor(() =>
			expect(deleteWorkflowRun).toHaveBeenCalledExactlyOnceWith({
				runId: run.runId,
				requestId: expect.any(String),
				expectedChildChatIds: [],
			}),
		);
	});
	it('keeps the reviewed list after the row unmounts and blocks changed ownership', async () => {
		const run = makeRun({ status: 'completed', ownedChatIds: ['moved'] });
		const { update } = renderRun(run);
		const confirm = await openAction('Delete');
		await update(run, false);
		expect(document.querySelector('[data-sidebar-run-menu]')).toBeNull();
		expect(screen.getByRole('button', { name: 'Delete' })).toBe(confirm);
		expect(confirm.hasAttribute('disabled')).toBe(false);
		await update({ ...run, ownedChatIds: ['replacement'] }, false);
		expect(screen.getByRole('list', { name: 'Chats to delete (1)' }).textContent).toContain(
			'Chat moved',
		);
		expect(confirm.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(confirm);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(confirm.isConnected).toBe(false));
		expect(deleteWorkflowRun).not.toHaveBeenCalled();
	});
	it('requires a new confirmation when ownership changes and keeps the first list visible', async () => {
		const run = makeRun({ status: 'completed', ownedChatIds: ['moved'] });
		const { update } = renderRun(run);
		const confirm = await openAction('Delete');
		await update({ ...run, ownedChatIds: ['moved', 'new'] });
		expect(screen.getByRole('alert').textContent).toContain('Review the new list');
		expect(screen.getByRole('list', { name: 'Chats to delete (1)' }).textContent).not.toContain(
			'new',
		);
		expect(confirm.hasAttribute('disabled')).toBe(true);
		await update({ ...run, ownedChatIds: ['moved'] });
		expect(screen.getByRole('alert')).toBeTruthy();
		expect(confirm.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(confirm);
		expect(deleteWorkflowRun).not.toHaveBeenCalled();
		await update({ ...run, ownedChatIds: ['moved', 'new'] });
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		const next = await openAction('Delete');
		expect(screen.getByRole('list', { name: 'Chats to delete (2)' }).textContent).toContain(
			'Chat new',
		);
		await fireEvent.click(next);
		await waitFor(() =>
			expect(deleteWorkflowRun).toHaveBeenCalledWith(
				expect.objectContaining({ expectedChildChatIds: ['moved', 'new'] }),
			),
		);
	});
	it('requires a new request and review of remaining chats after a partial deletion', async () => {
		const run = makeRun({
			status: 'completed',
			childChatIds: ['child'],
			ownedChatIds: ['child', 'moved'],
		});
		const { update, error } = renderRun(run);
		const confirm = await openAction('Delete');
		vi.mocked(deleteWorkflowRun).mockRejectedValueOnce(new Error('Interrupted'));
		await fireEvent.click(confirm);
		await waitFor(() => expect(error).toHaveBeenCalledWith('Interrupted'));
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Delete' })).toBeNull());
		await update({ ...run, isArchived: true, childChatIds: [], ownedChatIds: ['moved'] });
		expect(deleteWorkflowRun).toHaveBeenCalledOnce();
		const next = await openAction('Delete');
		const list = screen.getByRole('list', { name: 'Chats to delete (1)' });
		expect(within(list).getByText('moved')).toBeTruthy();
		expect(within(list).queryByText('child')).toBeNull();
		await fireEvent.click(next);
		await waitFor(() => expect(deleteWorkflowRun).toHaveBeenCalledTimes(2));
		const [first, second] = vi.mocked(deleteWorkflowRun).mock.calls;
		expect(first[0]).toEqual({
			runId: run.runId,
			requestId: expect.any(String),
			expectedChildChatIds: ['child', 'moved'],
		});
		expect(second[0]).toEqual({
			...first[0],
			requestId: expect.any(String),
			expectedChildChatIds: ['moved'],
		});
		expect(second[0].requestId).not.toBe(first[0].requestId);
	});
	it('reuses the Archive command only within the open confirmation', async () => {
		const name = 'Archive';
		const command = vi.mocked(archiveWorkflowRun);
		const { error } = renderRun(makeRun({ status: 'completed' }));
		command.mockRejectedValueOnce(new Error('Lost response'));
		const confirm = await openAction(name);
		await fireEvent.click(confirm);
		await waitFor(() => expect(error).toHaveBeenCalledWith('Lost response'));
		await fireEvent.click(confirm);
		await waitFor(() => expect(command).toHaveBeenCalledTimes(2));
		expect(command.mock.calls[1]).toEqual(command.mock.calls[0]);
		await waitFor(() => expect(screen.queryByRole('button', { name })).toBeNull());
		await fireEvent.click(await openAction(name));
		await waitFor(() => expect(command).toHaveBeenCalledTimes(3));
		expect(command.mock.calls[2][0].requestId).not.toBe(command.mock.calls[0][0].requestId);
	});
	it.each([
		['abandoned', 0, false, true],
		['abandoned', 1, false, false],
		['abandoned', 0, true, false],
		['stopped', 0, false, false],
	] as const)(
		'gates archive separately from deletion for unresolved %s runs with %i running and archived=%s',
		async (status, running, isArchived, allowed) => {
			const run = makeRun({
				status,
				isArchived,
				attention: { ...makeRun().attention, running, unknown: 1 },
				hasUnresolvedAttempts: true,
				childChatIds: ['child'],
				ownedChatIds: ['child'],
			});
			const { controls, calls } = makeControls();
			render(SidebarHost, {
				props: {
					chats: [],
					workflowControls: { ...controls, runs: [run] },
					projection: makeProjection([makeRunRow({ run, sortable: sortableRun(run) })]),
					autoLoadSavedSearches: false,
				},
			});
			await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
			await screen.findByRole('menuitem', { name: 'Expand delegated chats' });
			expect(screen.queryByRole('menuitem', { name: 'Delete' })).toBeNull();
			const archive = screen.queryByRole('menuitem', { name: 'Archive' });
			if (!allowed) {
				expect(archive).toBeNull();
				return;
			}
			await fireEvent.click(archive!);
			expect(archiveWorkflowRun).not.toHaveBeenCalled();
			await fireEvent.click(await screen.findByRole('button', { name: 'Archive' }));
			await waitFor(() =>
				expect(archiveWorkflowRun).toHaveBeenCalledWith({
					runId: run.runId,
					requestId: expect.any(String),
				}),
			);
			expect(calls.refresh).toHaveBeenCalledOnce();
		},
	);
});
