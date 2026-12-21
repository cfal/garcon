import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { stopWorkflowRun } from '$lib/api/workflows';
import { tick } from 'svelte';
import { afterEach, expect, it, onTestFinished, vi } from 'vitest';
import { subscribeWorkspaceEvents } from '$lib/events/workspace-router';
import { projectionInput } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import { buildSidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
import {
	buildSidebarWorkflowRows,
	sidebarEntries,
} from '$lib/sidebar/display/sidebar-workflow-rows';
import { WorkflowSidebar } from '$lib/workflows/runs/workflow-sidebar.svelte';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import SidebarHost from './SidebarHost.svelte';

vi.mock('$lib/api/workflows', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/workflows')>()),
	stopWorkflowRun: vi.fn(),
}));

afterEach(cleanup);

const headId = '1700000000000004';
const runId = '1700000000000001';
const child = '1700000000000002';
const descendant = '1700000000000003';
const action = 'Delete run and child chats';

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

async function renderHistory() {
	let owned = [child];
	let gate: PromiseWithResolvers<void> | undefined;
	let tailReads = 0;
	const sidebar = new WorkflowSidebar(async (_signal, offset = 0) => {
		if (offset) {
			tailReads++;
			await gate?.promise;
		}
		return {
			revision: 1,
			hasMoreTerminal: !offset,
			orders: { pinned: [], normal: [headId, runId], archived: [] },
			...(!offset && { runIds: [headId, runId] }),
			runs: offset ? [run(runId, owned)] : [run(headId, [])],
		};
	});
	onTestFinished(() => sidebar.dispose());
	const fixture = openPushFixture();
	onTestFinished(() => fixture.close());
	const invalidate = vi.fn();
	onTestFinished(
		subscribeWorkspaceEvents(fixture.ws, {
			apiProviders: { invalidate: vi.fn() },
			chatBoardInvalidations: { publish: vi.fn() },
			executors: { applySnapshot: vi.fn() },
			preambles: { refreshIfLoaded: vi.fn() },
			preambleSelections: { publish: vi.fn() },
			remoteSettings: { applySnapshot: vi.fn() },
			scheduledPrompts: { refreshIfLoaded: vi.fn() },
			snippets: { refreshIfLoaded: vi.fn() },
			ticketsInvalidations: { publish: vi.fn() },
			workflows: { sidebar, invalidate },
		}),
	);
	sidebar.setOwner('test');
	sidebar.setConnected(true);
	sidebar.setVisible(true);
	await waitFor(() => expect(sidebar.snapshot?.runs).toHaveLength(2));
	render(SidebarHost, {
		props: {
			chats: [],
			autoLoadSavedSearches: false,
			workflowControls: {
				get runs() {
					return sidebar.snapshot?.runs;
				},
				get ownershipPending() {
					return sidebar.ownershipPending;
				},
				get stale() {
					return sidebar.stale;
				},
				loading: false,
				failed: false,
				hasSnapshot: true,
				toggle: vi.fn(),
				openRun: vi.fn(),
				openChat: vi.fn(),
				retry: vi.fn(),
				chatTitle: (id: string) => 'Chat ' + id,
			},
			get projection() {
				const entries = sidebarEntries([], sidebar.snapshot, '');
				const { rowModel } = buildSidebarChatListProjection(
					projectionInput(entries.allChats, { groupingFields: [] }),
				);
				return { rowModel: buildSidebarWorkflowRows(rowModel, null) };
			},
		},
	});
	return {
		sidebar,
		fixture,
		invalidate,
		delayTail(ids: string[]) {
			owned = ids;
			const page = Promise.withResolvers<void>();
			gate = page;
			const expected = tailReads + 1;
			return {
				resolve: page.resolve,
				started: () => waitFor(() => expect(tailReads).toBe(expected), { timeout: 3000 }),
			};
		},
	};
}

it('disables branch deletion for a historical run across delegation and deletion without workflow invalidation', async () => {
	const { fixture, sidebar, invalidate, delayTail } = await renderHistory();
	let owned = [child];
	let confirm = await openBranch();
	for (const event of [
		{ type: 'chat-list-refresh-requested', reason: 'chat-added', chatId: descendant },
		{ type: 'chat-session-deleted', chatId: descendant },
	]) {
		const previous = owned;
		expectList(previous);
		expect(confirm.hasAttribute('disabled')).toBe(false);
		owned = event.type === 'chat-session-deleted' ? [child] : [child, descendant];
		const page = delayTail(owned);
		fixture.send(event);
		await tick();
		expect(confirm.hasAttribute('disabled')).toBe(true);
		expect(sidebar.stale).toBe(false);
		await page.started();
		expect(sidebar.ownershipPending).toBe(true);
		page.resolve();
		await waitFor(() => expect(sidebar.ownershipPending).toBe(false));
		expect(await screen.findByText(/The affected chats changed/)).toBeTruthy();
		expect(confirm.hasAttribute('disabled')).toBe(true);
		expectList(previous);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		confirm = await openBranch();
		expectList(owned);
		expect(confirm.hasAttribute('disabled')).toBe(false);
	}
	expect(invalidate).not.toHaveBeenCalled();
});

it('keeps a historical confirmation disabled after reconnect until the refreshed ownership is reviewed', async () => {
	const { sidebar, delayTail } = await renderHistory();
	const confirm = await openBranch();
	expect(confirm.hasAttribute('disabled')).toBe(false);
	sidebar.setConnected(false);
	await tick();
	expect(confirm.hasAttribute('disabled')).toBe(true);
	const page = delayTail([child, descendant]);
	sidebar.setConnected(true);
	await page.started();
	expect(sidebar.stale).toBe(false);
	expect(sidebar.ownershipPending).toBe(true);
	expect(confirm.hasAttribute('disabled')).toBe(true);
	expectList([child]);
	page.resolve();
	await waitFor(() => expect(sidebar.ownershipPending).toBe(false));
	expect(await screen.findByText(/The affected chats changed/)).toBeTruthy();
	expect(confirm.hasAttribute('disabled')).toBe(true);
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	expect((await openBranch()).hasAttribute('disabled')).toBe(false);
	expectList([child, descendant]);
});

it('allows Stop while a registry refresh is waiting for historical ownership', async () => {
	const { fixture, sidebar, delayTail } = await renderHistory();
	const page = delayTail([child, descendant]);
	fixture.send({ type: 'chat-list-refresh-requested', reason: 'chat-added', chatId: descendant });
	await page.started();
	await fireEvent.click(screen.getByRole('button', { name: 'Actions for Recent' }));
	await fireEvent.click(await screen.findByRole('menuitem', { name: 'Stop' }));
	await fireEvent.click(await screen.findByRole('button', { name: 'Stop' }));
	expect(stopWorkflowRun).toHaveBeenCalledWith(expect.objectContaining({ runId: headId }));
	expect(sidebar.ownershipPending).toBe(true);
	page.resolve();
});
