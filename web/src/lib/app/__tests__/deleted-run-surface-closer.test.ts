import { afterEach, describe, expect, it, vi } from 'vitest';
import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { createNotificationsStore } from '$lib/stores/notifications.svelte.js';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';
import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { CANONICAL_FILES_WINDOW_ID } from '$lib/workspace/canonical-layout.js';
import { workflowRunSurface, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import {
	createWorkspaceLayoutStore,
	reduceWorkspaceLayout,
	type WorkspaceLayoutStore,
} from '$lib/workspace/workspace-layout.svelte.js';
import type { WorkflowRunStatus, WorkflowSidebarRun } from '$shared/workflow-types';
import { DeletedRunSurfaceCloser } from '../deleted-run-surface-closer.js';

const MAIN: WorkspaceWindowId = 'window-main';
const disposables: Array<{ destroy(): void }> = [];

function chatListPort() {
	const fetchStart = new Set<(generation: number) => void>();
	const refresh = new Set<(generation: number) => void>();
	let runs: readonly WorkflowSidebarRun[] = [];
	let available = true;
	return {
		port: {
			onChatListFetchStart(listener: (generation: number) => void) {
				fetchStart.add(listener);
				return () => fetchStart.delete(listener);
			},
			onChatListRefresh(listener: (generation: number) => void) {
				refresh.add(listener);
				return () => refresh.delete(listener);
			},
			get workflowRuns() {
				return runs;
			},
			get workflowRunsAvailable() {
				return available;
			},
		} satisfies Pick<
			ChatSessionsStore,
			'onChatListFetchStart' | 'onChatListRefresh' | 'workflowRuns' | 'workflowRunsAvailable'
		>,
		list(next: readonly WorkflowSidebarRun[]) {
			runs = next;
			available = true;
		},
		runsUnavailable() {
			runs = [];
			available = false;
		},
		fetchStarted(generation: number) {
			for (const listener of fetchStart) listener(generation);
		},
		accepted(generation: number) {
			for (const listener of refresh) listener(generation);
		},
		get listenerCount() {
			return fetchStart.size + refresh.size;
		},
	};
}

type ChatSessionsStore = ReturnType<typeof createChatSessionsStore>;

function retainedDecisions(initial: readonly string[] = []) {
	let retained = new Set(initial);
	return {
		port: {
			retainedDecisionRunIds: () => new Set(retained),
			pruneRetainedDecisions: vi.fn(
				(
					_retainedAtFetchStart: ReadonlySet<string>,
					_statuses: ReadonlyMap<string, WorkflowRunStatus>,
				) => undefined,
			),
		} satisfies Pick<WorkflowWorkspace, 'retainedDecisionRunIds' | 'pruneRetainedDecisions'>,
		replace(next: readonly string[]) {
			retained = new Set(next);
		},
	};
}

type PlaceRuns = (layout: WorkspaceLayoutStore) => void;

function openRun(layout: WorkspaceLayoutStore, runId: string, windowId: WorkspaceWindowId) {
	layout.publish(
		layout.revision,
		reduceWorkspaceLayout(layout.snapshot, [
			{ type: 'register-surface', surface: workflowRunSurface(runId), windowId },
		]),
	);
}

const inMain =
	(runId: string): PlaceRuns =>
	(layout) =>
		openRun(layout, runId, MAIN);

function assemble(place: PlaceRuns = () => undefined, retained: readonly string[] = []) {
	const chatList = chatListPort();
	const decisions = retainedDecisions(retained);
	const layout = createWorkspaceLayoutStore();
	place(layout);
	const notifications = createNotificationsStore();
	const closeSurface = vi.fn<() => Promise<boolean>>(async () => true);
	const closer = new DeletedRunSurfaceCloser({
		chatSessions: chatList.port,
		layout,
		workflows: decisions.port,
		notifications,
		closeSurface,
	});
	disposables.push(closer);
	return { chatList, decisions, layout, notifications, closeSurface, closer };
}

describe('DeletedRunSurfaceCloser', () => {
	afterEach(() => {
		for (const disposable of disposables.splice(0)) disposable.destroy();
	});

	it('closes the surface of a run that an accepted chat list no longer contains', () => {
		const h = assemble((layout) => {
			openRun(layout, 'run-gone', MAIN);
			openRun(layout, 'run-kept', CANONICAL_FILES_WINDOW_ID);
		});

		h.chatList.fetchStarted(1);
		h.chatList.list([workflowSidebarRun('run-kept')]);
		h.chatList.accepted(1);

		expect(h.closeSurface).toHaveBeenCalledExactlyOnceWith('workflow-run:run-gone');
	});

	it('does nothing when no run surface and no retained decision exists', () => {
		const h = assemble();

		h.chatList.fetchStarted(1);
		h.decisions.replace(['run-later']);
		h.chatList.list([]);
		h.chatList.accepted(1);

		expect(h.closeSurface).not.toHaveBeenCalled();
		expect(h.decisions.port.pruneRetainedDecisions).not.toHaveBeenCalled();
	});

	it('leaves alone the runs opened while the chat list was loading', () => {
		const h = assemble(inMain('run-open-at-start'));
		h.chatList.fetchStarted(1);
		openRun(h.layout, 'run-opened-later', CANONICAL_FILES_WINDOW_ID);

		h.chatList.list([]);
		h.chatList.accepted(1);

		expect(h.closeSurface.mock.calls).toEqual([['workflow-run:run-open-at-start']]);
	});

	it('prunes the decisions retained when the fetch began', () => {
		const h = assemble(undefined, ['run-finished', 'run-running']);
		h.chatList.fetchStarted(1);
		h.decisions.replace(['run-appeared-later']);
		h.chatList.list([
			workflowSidebarRun('run-finished', { status: 'failed' }),
			workflowSidebarRun('run-running'),
		]);

		h.chatList.accepted(1);

		expect(h.decisions.port.pruneRetainedDecisions).toHaveBeenCalledExactlyOnceWith(
			new Set(['run-finished', 'run-running']),
			new Map([
				['run-finished', 'failed'],
				['run-running', 'running'],
			]),
		);
		expect(h.closeSurface).not.toHaveBeenCalled();
	});

	it('keeps surfaces and decisions while workflow runs are unavailable', () => {
		const h = assemble(inMain('run-kept'), ['run-kept']);

		h.chatList.fetchStarted(1);
		h.chatList.runsUnavailable();
		h.chatList.accepted(1);
		expect(h.closeSurface).not.toHaveBeenCalled();
		expect(h.decisions.port.pruneRetainedDecisions).not.toHaveBeenCalled();

		h.chatList.fetchStarted(2);
		h.chatList.list([]);
		h.chatList.accepted(2);
		expect(h.closeSurface).toHaveBeenCalledExactlyOnceWith('workflow-run:run-kept');
	});

	it('reconciles each accepted fetch once', () => {
		const h = assemble(inMain('run-gone'));

		h.chatList.fetchStarted(1);
		h.chatList.list([]);
		h.chatList.accepted(1);
		h.chatList.accepted(1);

		expect(h.closeSurface).toHaveBeenCalledOnce();
	});

	it('ignores the refresh of a superseded fetch and reconciles the current one', () => {
		const h = assemble(inMain('run-older'));
		h.chatList.fetchStarted(1);
		openRun(h.layout, 'run-current', CANONICAL_FILES_WINDOW_ID);
		h.chatList.fetchStarted(2);

		h.chatList.list([]);
		h.chatList.accepted(1);

		expect(h.closeSurface).not.toHaveBeenCalled();

		h.chatList.accepted(2);

		expect(h.closeSurface.mock.calls).toEqual([
			['workflow-run:run-older'],
			['workflow-run:run-current'],
		]);
	});

	it('reports a failed close as an error notification', async () => {
		const h = assemble(inMain('run-gone'));
		h.closeSurface.mockRejectedValueOnce(new Error('Layout is locked'));
		h.chatList.fetchStarted(1);
		h.chatList.list([]);
		h.chatList.accepted(1);

		await vi.waitFor(() => expect(h.notifications.items).toHaveLength(1));

		expect(h.notifications.items).toMatchObject([{ tone: 'error', message: 'Layout is locked' }]);
	});

	it('reports a rejection that is not an error by its text', async () => {
		const h = assemble(inMain('run-gone'));
		h.closeSurface.mockRejectedValueOnce('surface is reserved');
		h.chatList.fetchStarted(1);
		h.chatList.list([]);
		h.chatList.accepted(1);

		await vi.waitFor(() => expect(h.notifications.items).toHaveLength(1));

		expect(h.notifications.items).toMatchObject([
			{ tone: 'error', message: 'surface is reserved' },
		]);
	});

	it('ignores a close failure that arrives after disposal', async () => {
		const h = assemble(inMain('run-gone'));
		const closing = Promise.withResolvers<boolean>();
		h.closeSurface.mockReturnValueOnce(closing.promise);
		h.chatList.fetchStarted(1);
		h.chatList.list([]);
		h.chatList.accepted(1);
		expect(h.closeSurface).toHaveBeenCalledOnce();

		h.closer.destroy();
		closing.reject(new Error('Layout is locked'));
		await expect(closing.promise).rejects.toThrow('Layout is locked');

		expect(h.notifications.items).toEqual([]);
	});

	it('stops listening when disposed', () => {
		const h = assemble(inMain('run-gone'));
		expect(h.chatList.listenerCount).toBe(2);

		h.closer.destroy();
		h.chatList.fetchStarted(1);
		h.chatList.list([]);
		h.chatList.accepted(1);

		expect(h.chatList.listenerCount).toBe(0);
		expect(h.closeSurface).not.toHaveBeenCalled();
	});

	describe('with the chat session store', () => {
		function withStore() {
			const listChats = vi.fn(async () => chatListResponse());
			const chatSessions = createChatSessionsStore({ listChats });
			const layout = createWorkspaceLayoutStore();
			openRun(layout, 'run-gone', MAIN);
			openRun(layout, 'run-kept', CANONICAL_FILES_WINDOW_ID);
			const decisions = retainedDecisions();
			const notifications = createNotificationsStore();
			const closeSurface = vi.fn<() => Promise<boolean>>(async () => true);
			const closer = new DeletedRunSurfaceCloser({
				chatSessions,
				layout,
				workflows: decisions.port,
				notifications,
				closeSurface,
			});
			disposables.push(closer);
			return { chatSessions, listChats, closeSurface };
		}

		it('closes a deleted run after the chat list was accepted', async () => {
			const h = withStore();
			h.listChats.mockResolvedValue(
				chatListResponse({ workflowRuns: [workflowSidebarRun('run-kept')] }),
			);

			await h.chatSessions.quietRefreshChats();

			expect(h.closeSurface).toHaveBeenCalledExactlyOnceWith('workflow-run:run-gone');
		});

		it('leaves the surfaces alone when the chat list fails to load', async () => {
			const h = withStore();
			h.listChats.mockRejectedValue(new Error('Offline'));
			const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);

			await h.chatSessions.quietRefreshChats();

			expect(h.closeSurface).not.toHaveBeenCalled();
			consoleError.mockRestore();
		});

		it('leaves the surfaces alone when disposed while the chat list is loading', async () => {
			const h = withStore();
			const pending = Promise.withResolvers<ReturnType<typeof chatListResponse>>();
			h.listChats.mockReturnValueOnce(pending.promise);
			const refreshing = h.chatSessions.quietRefreshChats();
			for (const disposable of disposables.splice(0)) disposable.destroy();
			pending.resolve(chatListResponse());

			await refreshing;

			expect(h.closeSurface).not.toHaveBeenCalled();
		});
	});
});
