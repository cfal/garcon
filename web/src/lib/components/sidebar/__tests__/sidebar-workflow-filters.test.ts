import { sortableRun } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import {
	buildSidebarWorkflowRows,
	sidebarEntries,
} from '$lib/sidebar/display/sidebar-workflow-rows';
import { buildSidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
import { projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { togglePinned } from '$lib/api/chats';
import { archiveWorkflowRun, deleteWorkflowRun, stopWorkflowRun } from '$lib/api/workflows';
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
	stopWorkflowRun: vi.fn(),
	deleteWorkflowRun: vi.fn(),
}));
vi.mock('$lib/paraglide/messages.js', async (importOriginal) => {
	const original = await importOriginal<typeof import('$lib/paraglide/messages.js')>();
	return {
		...original,
		sidebar_run_menu: () => 'Run actions',
		sidebar_run_delete: () => 'Delete run',
		sidebar_run_delete_branch: () => 'Delete run and child chats',
		sidebar_run_keep_children: () => 'Keep chats',
		sidebar_run_owned_count: ({ count }: { count: number }) => `Chats to delete (${count})`,
		sidebar_run_membership_changed: () => 'Review the new list.',
		sidebar_workflow_filter_loading: () => 'Loading workflow runs...',
		sidebar_workflow_filter_failed: () => 'Workflow runs could not be loaded.',
		sidebar_workflow_filter_stale: () => 'Showing saved workflow runs.',
		sidebar_workflow_filter_waiting: () => 'Waiting to reconnect to load workflow runs',
		sidebar_workflow_filter_retry: () => 'Retry',
		sidebar_workflow_filter_no_matches: () => 'No matching chats or workflow runs',
	};
});

interface ControlsFixture {
	controls: SidebarWorkflowControls;
	calls: {
		toggle: ReturnType<typeof vi.fn>;
		openRun: ReturnType<typeof vi.fn>;
		openChat: ReturnType<typeof vi.fn>;
		retry: ReturnType<typeof vi.fn>;
	};
}

function makeControls(
	overrides: Partial<
		Pick<SidebarWorkflowControls, 'loading' | 'failed' | 'stale' | 'hasSnapshot'>
	> = {},
): ControlsFixture {
	const calls = {
		toggle: vi.fn(),
		openRun: vi.fn(),
		openChat: vi.fn(),
		retry: vi.fn(),
	};
	const controls: SidebarWorkflowControls = {
		loading: overrides.loading ?? false,
		failed: overrides.failed ?? false,
		stale: overrides.stale ?? false,
		ownershipPending: false,
		hasSnapshot: overrides.hasSnapshot ?? false,
		toggle: calls.toggle,
		openRun: calls.openRun,
		openChat: calls.openChat,
		chatTitle: (chatId) => `Chat ${chatId}`,
		retry: calls.retry,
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

	it('keeps ordinary chat creation available during workflow loading', async () => {
		const { controls } = makeControls({ loading: true });
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('No chats yet')).toBeTruthy();
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBe('loading');
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('keeps ordinary chat creation available during workflow failure', async () => {
		const { controls, calls } = makeControls({ failed: true });
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('No chats yet')).toBeTruthy();
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBe('failed');
		const retry = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]');
		expect(retry).toBeTruthy();
		await fireEvent.click(retry!);
		expect(calls.retry).toHaveBeenCalledOnce();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('does not insert a status strip during a healthy refresh with visible chats', () => {
		const { controls } = makeControls({
			loading: true,
			stale: false,
			failed: false,
			hasSnapshot: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-status="loading"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.queryByText('Loading workflow runs...')).toBeNull();
	});

	it('does not insert a status strip during a healthy refresh with visible workflow rows', () => {
		const { controls } = makeControls({
			loading: true,
			stale: false,
			failed: false,
			hasSnapshot: true,
		});
		render(SidebarChatListHost, {
			props: {
				chats: [],
				workflowControls: controls,
				projection: makeProjection([makeRunRow()]),
			},
		});
		expect(document.querySelector('[data-sidebar-workflow-run="run-1"]')).toBeTruthy();
		expect(document.querySelector('[data-slot="sidebar-workflow-status"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-status="loading"]')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.queryByText('Loading workflow runs...')).toBeNull();
	});

	it('hides Retry while refreshing a stale snapshot', () => {
		const { controls } = makeControls({
			loading: true,
			stale: true,
			hasSnapshot: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBeNull();
		expect(strip?.getAttribute('data-sidebar-workflow-stale')).toBe('true');
		expect(strip?.textContent).toContain('Showing saved workflow runs.');
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.queryByText('Loading workflow runs...')).toBeNull();
	});

	it('shows waiting-to-reconnect status and keeps New Chat', async () => {
		const { controls } = makeControls({
			stale: true,
			loading: false,
			failed: false,
			hasSnapshot: false,
		});
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
		expect(
			document
				.querySelector('[data-slot="sidebar-workflow-status"]')
				?.getAttribute('data-sidebar-workflow-status'),
		).toBe('waiting');
		expect(screen.getByText('No chats yet')).toBeTruthy();
		expect(screen.queryByText('Showing saved workflow runs.')).toBeNull();
		expect(screen.queryByText('No workflow runs yet')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('shows waiting-to-reconnect status above visible chats', () => {
		const { controls } = makeControls({
			stale: true,
			loading: false,
			failed: false,
			hasSnapshot: false,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
		expect(screen.queryByText('Showing saved workflow runs.')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
	});

	it('keeps visible chats usable while showing workflow failure and retry', async () => {
		const { controls, calls } = makeControls({
			failed: true,
			stale: true,
		});
		render(SidebarChatListHost, {
			props: { chats: [makeChat(1)], workflowControls: controls },
		});
		expect(screen.getByText('Chat 1')).toBeTruthy();
		const strip = document.querySelector('[data-slot="sidebar-workflow-status"]');
		expect(strip?.getAttribute('data-sidebar-workflow-status')).toBe('failed');
		expect(strip?.getAttribute('data-sidebar-workflow-stale')).toBe('true');
		const retry = document.querySelector<HTMLButtonElement>('[data-sidebar-workflow-retry]');
		expect(retry).toBeTruthy();
		await fireEvent.click(retry!);
		expect(calls.retry).toHaveBeenCalledOnce();
	});

	it('uses workflow-aware search empty states', () => {
		const all = makeControls({ hasSnapshot: true });
		const second = render(SidebarChatListHost, {
			props: { chats: [], searchFilter: 'zzz', workflowControls: all.controls },
		});
		expect(screen.getByText('No matching chats or workflow runs')).toBeTruthy();
		second.unmount();
	});

	it('waits for the first snapshot when never connected', async () => {
		const { controls } = makeControls({
			stale: false,
			loading: false,
			failed: false,
			hasSnapshot: false,
		});
		const onNewChat = vi.fn();
		render(SidebarChatListHost, {
			props: { chats: [], onNewChat, workflowControls: controls },
		});
		expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
		expect(document.querySelector('[data-sidebar-workflow-status="waiting"]')).toBeTruthy();
		expect(screen.queryByText('Showing saved workflow runs.')).toBeNull();
		expect(screen.queryByText('No workflow runs yet')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.getByText('No chats yet')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'New Chat' }));
		expect(onNewChat).toHaveBeenCalledOnce();
	});

	it('does not claim no-match results without a snapshot', () => {
		const { controls } = makeControls({
			stale: false,
			loading: false,
			failed: false,
			hasSnapshot: false,
		});
		render(SidebarChatListHost, {
			props: { chats: [], searchFilter: 'zzz', workflowControls: controls },
		});
		expect(screen.getByText('Waiting to reconnect to load workflow runs')).toBeTruthy();
		expect(screen.queryByText('No matching workflow runs')).toBeNull();
		expect(screen.queryByText('No matching chats or workflow runs')).toBeNull();
		expect(document.querySelector('[data-sidebar-workflow-retry]')).toBeNull();
		expect(screen.getByText('No matching chats')).toBeTruthy();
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
	const branchAction = 'Delete run and child chats';
	afterEach(() => {
		vi.mocked(togglePinned).mockReset();
		vi.mocked(deleteWorkflowRun).mockReset();
		vi.mocked(archiveWorkflowRun).mockReset();
		vi.mocked(stopWorkflowRun).mockReset();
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
			expect(calls.retry).not.toHaveBeenCalled();
			expect(error).not.toHaveBeenCalled();
		},
	);

	it('reports a failed pin and refreshes history without replaying the toggle', async () => {
		const { calls, error } = renderRun(makeRun({ status: 'completed' }));
		vi.mocked(togglePinned).mockRejectedValueOnce(new Error('Lost response'));
		await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Pin' }));
		await waitFor(() => expect(error).toHaveBeenCalledWith('Lost response'));
		expect(calls.retry).toHaveBeenCalledOnce();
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
			const confirm = await openAction(branchAction);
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
					deleteChildChats: true,
					expectedChildChatIds: ownedChatIds,
				}),
			);
		},
	);
	it('does not infer destructive scope from direct children or linked chats', async () => {
		renderRun(makeRun({ status: 'completed', childChatIds: ['ordinary'], ownedChatIds: [] }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
		await screen.findByRole('menuitem', { name: 'Delete run' });
		expect(screen.queryByRole('menuitem', { name: branchAction })).toBeNull();
	});
	it('keeps the reviewed list after the row unmounts and blocks changed ownership', async () => {
		const run = makeRun({ status: 'completed', ownedChatIds: ['moved'] });
		const { update } = renderRun(run);
		const confirm = await openAction(branchAction);
		await update(run, false);
		expect(document.querySelector('[data-sidebar-run-menu]')).toBeNull();
		expect(screen.getByRole('button', { name: branchAction })).toBe(confirm);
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
		const confirm = await openAction(branchAction);
		await update({ ...run, ownedChatIds: ['moved', 'new'] });
		expect(screen.getByRole('alert').textContent).toContain('Review the new list');
		expect(screen.getByRole('list', { name: 'Chats to delete (1)' }).textContent).not.toContain(
			'new',
		);
		expect(confirm.hasAttribute('disabled')).toBe(true);
		await fireEvent.click(confirm);
		expect(deleteWorkflowRun).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		const next = await openAction(branchAction);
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
		const confirm = await openAction(branchAction);
		vi.mocked(deleteWorkflowRun).mockRejectedValueOnce(new Error('Interrupted'));
		await fireEvent.click(confirm);
		await waitFor(() => expect(error).toHaveBeenCalledWith('Interrupted'));
		await waitFor(() => expect(screen.queryByRole('button', { name: branchAction })).toBeNull());
		await update({ ...run, isArchived: true, childChatIds: [], ownedChatIds: ['moved'] });
		expect(deleteWorkflowRun).toHaveBeenCalledOnce();
		const next = await openAction(branchAction);
		const list = screen.getByRole('list', { name: 'Chats to delete (1)' });
		expect(within(list).getByText('moved')).toBeTruthy();
		expect(within(list).queryByText('child')).toBeNull();
		await fireEvent.click(next);
		await waitFor(() => expect(deleteWorkflowRun).toHaveBeenCalledTimes(2));
		const [first, second] = vi.mocked(deleteWorkflowRun).mock.calls;
		expect(first[0].expectedChildChatIds).toEqual(['child', 'moved']);
		expect(second[0].expectedChildChatIds).toEqual(['moved']);
		expect(second[0].requestId).not.toBe(first[0].requestId);
	});
	it.each(['Stop', 'Archive'] as const)(
		'reuses the %s command only within the open confirmation',
		async (name) => {
			const command = name === 'Stop' ? vi.mocked(stopWorkflowRun) : vi.mocked(archiveWorkflowRun);
			const { error } = renderRun(makeRun({ status: name === 'Stop' ? 'running' : 'completed' }));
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
		},
	);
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
			expect(screen.queryByRole('menuitem', { name: /Delete run/ })).toBeNull();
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
			expect(calls.retry).toHaveBeenCalledOnce();
		},
	);
	it.each([false, true])(
		'requires fresh review only for child deletion after failure with unchanged membership (deleteChildChats=%s)',
		async (deleteChildChats) => {
			const { controls, calls } = makeControls();
			const error = vi.fn();
			const runs = [
				makeRun({ status: 'completed', childChatIds: ['child'], ownedChatIds: ['child'] }),
			];
			const entries = sidebarEntries(
				[sidebarChat('child')],
				{
					runs,
					orders: { pinned: [], archived: [], normal: ['run-1', 'child'] },
					revision: 1,
					hasMoreTerminal: false,
				},
				'',
			);
			const rowModel = buildSidebarWorkflowRows(
				buildSidebarChatListProjection(projectionInput(entries.allChats)).rowModel,
				null,
			);
			render(SidebarHost, {
				props: {
					chats: [sidebarChat('child')],
					workflowControls: { ...controls, runs },
					projection: { rowModel },
					notifications: { error },
					autoLoadSavedSearches: false,
				},
			});
			await fireEvent.click(await screen.findByRole('button', { name: 'Run actions' }));
			const name = deleteChildChats ? 'Delete run and child chats' : 'Delete run';
			await fireEvent.click(await screen.findByRole('menuitem', { name }));
			expect(deleteWorkflowRun).not.toHaveBeenCalled();
			vi.mocked(deleteWorkflowRun).mockRejectedValueOnce(new Error('Run is busy'));
			await fireEvent.click(await screen.findByRole('button', { name }));
			await waitFor(() => expect(error).toHaveBeenCalledWith('Run is busy'));
			expect(deleteWorkflowRun).toHaveBeenCalledWith({
				runId: 'run-1',
				requestId: expect.any(String),
				deleteChildChats,
				...(deleteChildChats ? { expectedChildChatIds: ['child'] } : {}),
			});
			if (!deleteChildChats)
				expect(vi.mocked(deleteWorkflowRun).mock.calls[0][0]).not.toHaveProperty(
					'expectedChildChatIds',
				);
			expect(calls.retry).toHaveBeenCalledOnce();
			if (deleteChildChats) {
				await waitFor(() => expect(screen.queryByRole('button', { name })).toBeNull());
				const next = await openAction(name);
				expect(screen.getByRole('list', { name: 'Chats to delete (1)' }).textContent).toContain(
					'child',
				);
				expect(deleteWorkflowRun).toHaveBeenCalledOnce();
				await fireEvent.click(next);
			} else {
				await fireEvent.click(screen.getByRole('button', { name }));
			}
			await waitFor(() => expect(deleteWorkflowRun).toHaveBeenCalledTimes(2));
			const [first, retry] = vi.mocked(deleteWorkflowRun).mock.calls;
			if (deleteChildChats) {
				expect(retry[0].requestId).not.toBe(first[0].requestId);
				expect(retry[0]).toEqual({ ...first[0], requestId: expect.any(String) });
			} else {
				expect(retry).toEqual(first);
			}
		},
	);
});
