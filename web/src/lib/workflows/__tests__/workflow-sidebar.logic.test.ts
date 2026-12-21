import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowSidebarResponse, WorkflowSidebarRun } from '$shared/workflow-types';
import {
	WORKFLOW_SIDEBAR_RETRY_DELAYS_MS,
	WorkflowSidebar,
	type WorkflowSidebarRead,
} from '../runs/workflow-sidebar.svelte.js';

interface Deferred<T> {
	readonly promise: Promise<T>;
	resolve(value: T): void;
	reject(error: unknown): void;
}

function deferred<T>(): Deferred<T> {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

function sidebarRun(runId: string): WorkflowSidebarRun {
	return {
		runId,
		name: `Synthetic run ${runId}`,
		status: 'running',
		origin: { kind: 'manual' },
		updatedAt: '2026-12-11T00:00:00Z',
		journalVersion: 1,
		attention: { running: 1, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/project',
		executorId: 'local',
		isArchived: false,
		isPinned: false,
		childChatIds: [],
		ownedChatIds: [],
	};
}

function sidebarResponse(
	revision: number,
	runIds: readonly string[] = [],
): WorkflowSidebarResponse {
	return {
		revision,
		runs: runIds.map(sidebarRun),
		orders: { normal: [...runIds], archived: [], pinned: [] },
		hasMoreTerminal: false,
	};
}

function controlledRead() {
	const calls: { signal: AbortSignal; deferred: Deferred<WorkflowSidebarResponse> }[] = [];
	const read = vi.fn<WorkflowSidebarRead>((signal: AbortSignal) => {
		const request = deferred<WorkflowSidebarResponse>();
		calls.push({ signal, deferred: request });
		return request.promise;
	});
	return { read, calls };
}

async function flushMicrotasks(): Promise<void> {
	for (let index = 0; index < 8; index += 1) await Promise.resolve();
}

const stores: WorkflowSidebar[] = [];

function createStore(read: WorkflowSidebarRead): WorkflowSidebar {
	const store = new WorkflowSidebar(read);
	stores.push(store);
	return store;
}

function startedSidebar() {
	const { read, calls } = controlledRead();
	const store = createStore(read);
	store.setOwner('owner-a');
	store.setVisible(true);
	store.setConnected(true);
	return { read, calls, store };
}

afterEach(() => {
	for (const store of stores) store.dispose();
	stores.length = 0;
	vi.useRealTimers();
	vi.restoreAllMocks();
});

describe('WorkflowSidebar', () => {
	it('closes deleted panes only from current registry membership after external invalidation', async () => {
		const { read, calls } = controlledRead();
		const store = createStore(read);
		const open = ['deleted', 'older'];
		const closeRun = vi.fn();
		store.bindRunSurfaces({ openRunIds: () => [...open], closeRun });
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		expect(closeRun).not.toHaveBeenCalled();

		store.invalidate(3);
		calls[1].deferred.resolve({ ...sidebarResponse(2), runIds: [] });
		await flushMicrotasks();
		expect(closeRun).not.toHaveBeenCalled();

		open.push('new');
		calls[2].deferred.resolve({
			...sidebarResponse(3, ['latest']),
			runIds: ['latest', 'older'],
			hasMoreTerminal: true,
		});
		await flushMicrotasks();
		expect(closeRun.mock.calls).toEqual([['deleted']]);
	});

	it('waits for owner, connection and visibility before the first snapshot read', async () => {
		const { read, calls } = controlledRead();
		const store = createStore(read);
		expect(store.snapshot).toBeNull();
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
		expect(store.failed).toBe(false);
		expect(store.generation).toBe(0);
		expect(store.ownerGeneration).toBe(0);

		store.setOwner('owner-a');
		expect(store.generation).toBe(1);
		expect(store.ownerGeneration).toBe(1);
		expect(store.stale).toBe(false);
		expect(read).not.toHaveBeenCalled();

		store.setVisible(true);
		expect(read).not.toHaveBeenCalled();

		store.setConnected(true);
		expect(read).toHaveBeenCalledTimes(1);
		expect(calls[0].signal.aborted).toBe(false);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);

		const loaded = sidebarResponse(4, ['run-a']);
		calls[0].deferred.resolve(loaded);
		await flushMicrotasks();
		expect(store.snapshot).toBe(loaded);
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
		expect(store.failed).toBe(false);
		expect(store.generation).toBe(1);
		expect(store.ownerGeneration).toBe(1);
	});

	it('starts the first snapshot when the owner arrives after foreground and connection', async () => {
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setVisible(true);
		store.setConnected(true);
		expect(read).not.toHaveBeenCalled();

		store.setOwner('owner-a');
		expect(read).toHaveBeenCalledTimes(1);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		calls[0].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(2);
		expect(store.stale).toBe(false);
	});

	it('treats repeated owner, visibility and connection state as a no-op', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
		expect(read).toHaveBeenCalledTimes(1);
		expect(store.generation).toBe(1);
		expect(store.ownerGeneration).toBe(1);
		expect(store.snapshot?.revision).toBe(1);
	});

	it('keeps healthy online invalidation and foreground loading fresh until covered', async () => {
		const { read, calls, store } = startedSidebar();
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.invalidate(2);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		calls[1].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(store.stale).toBe(false);

		store.setVisible(false);
		store.setVisible(true);
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		calls[2].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(store.stale).toBe(false);
	});

	it('tracks ownerGeneration only for actual owner changes', async () => {
		const { read, calls } = controlledRead();
		const store = createStore(read);
		expect(store.generation).toBe(0);
		expect(store.ownerGeneration).toBe(0);

		store.setOwner('owner-a');
		expect(store.generation).toBe(1);
		expect(store.ownerGeneration).toBe(1);
		store.setOwner('owner-a');
		expect(store.generation).toBe(1);
		expect(store.ownerGeneration).toBe(1);

		store.setVisible(true);
		store.setConnected(true);
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		store.setConnected(false);
		store.setConnected(true);
		expect(store.generation).toBe(2);
		expect(store.ownerGeneration).toBe(1);
		calls[1].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.setOwner('owner-b');
		expect(store.generation).toBe(3);
		expect(store.ownerGeneration).toBe(2);
		calls[2].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();

		store.setOwner(null);
		expect(store.generation).toBe(4);
		expect(store.ownerGeneration).toBe(3);
		store.setOwner(null);
		expect(store.generation).toBe(4);
		expect(store.ownerGeneration).toBe(3);
	});

	it('clears state and ignores late data when the owner changes', async () => {
		const { read, calls, store } = startedSidebar();
		expect(read).toHaveBeenCalledTimes(1);

		store.setOwner('owner-b');
		expect(store.generation).toBe(2);
		expect(store.ownerGeneration).toBe(2);
		expect(store.snapshot).toBeNull();
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		expect(calls[0].signal.aborted).toBe(true);
		expect(read).toHaveBeenCalledTimes(2);

		calls[0].deferred.resolve(sidebarResponse(9, ['run-a']));
		await flushMicrotasks();
		expect(store.snapshot).toBeNull();
		expect(store.loading).toBe(true);

		const current = sidebarResponse(2, ['run-b']);
		calls[1].deferred.resolve(current);
		await flushMicrotasks();
		expect(store.snapshot).toBe(current);
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
		expect(store.generation).toBe(2);
		expect(store.ownerGeneration).toBe(2);
	});

	it('clears authority immediately on confirmed logout and ignores late data', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(5, ['run-a']));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(5);

		store.invalidate(6);
		expect(read).toHaveBeenCalledTimes(2);
		const generation = store.generation;
		const ownerGeneration = store.ownerGeneration;

		store.setOwner(null);
		expect(store.generation).toBe(generation + 1);
		expect(store.ownerGeneration).toBe(ownerGeneration + 1);
		expect(store.snapshot).toBeNull();
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
		expect(store.failed).toBe(false);
		expect(calls[1].signal.aborted).toBe(true);

		calls[1].deferred.resolve(sidebarResponse(6));
		await flushMicrotasks();
		expect(store.snapshot).toBeNull();

		store.invalidate(7);
		store.retry();
		store.setOwner(null);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.generation).toBe(generation + 1);
		expect(store.ownerGeneration).toBe(ownerGeneration + 1);
	});

	it('ignores duplicate, older and malformed invalidation hints', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(5));
		await flushMicrotasks();

		store.invalidate(5);
		store.invalidate(4);
		store.invalidate(-1);
		store.invalidate(1.5);
		store.invalidate(Number.MAX_SAFE_INTEGER + 1);
		expect(read).toHaveBeenCalledTimes(1);

		store.invalidate(6);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		store.invalidate(6);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(false);

		calls[1].deferred.resolve(sidebarResponse(6));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(6);
		expect(store.stale).toBe(false);
	});

	it('coalesces mid-read invalidations into one trailing request', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.invalidate(2);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		store.invalidate(3);
		store.invalidate(4);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);

		calls[1].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.snapshot?.revision).toBe(2);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(true);

		calls[2].deferred.resolve(sidebarResponse(4));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(4);
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
		expect(read).toHaveBeenCalledTimes(3);
	});

	it('does not trail when the in-flight response already covers the invalidation', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.invalidate(2);
		store.invalidate(3);
		expect(store.stale).toBe(false);
		calls[1].deferred.resolve(sidebarResponse(3));
		await flushMicrotasks();
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.snapshot?.revision).toBe(3);
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
	});

	it('stops without a trailing loop when the server revision does not advance', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(5));
		await flushMicrotasks();

		store.invalidate(7);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		calls[1].deferred.resolve(sidebarResponse(5));
		await flushMicrotasks();
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(true);
		expect(store.snapshot?.revision).toBe(5);

		store.invalidate(6);
		expect(read).toHaveBeenCalledTimes(2);
		store.retry();
		expect(read).toHaveBeenCalledTimes(3);
		calls[2].deferred.resolve(sidebarResponse(7));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(7);
		expect(store.stale).toBe(false);
	});

	it('defers invalidations while hidden and forces a snapshot on reveal', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.setVisible(false);
		store.invalidate(2);
		store.invalidate(3);
		expect(read).toHaveBeenCalledTimes(1);
		expect(store.snapshot?.revision).toBe(1);
		expect(store.stale).toBe(true);

		store.setVisible(true);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(true);
		calls[1].deferred.resolve(sidebarResponse(3));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(3);
		expect(store.stale).toBe(false);
		expect(store.loading).toBe(false);

		store.setVisible(false);
		store.setVisible(true);
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		calls[2].deferred.resolve(sidebarResponse(3));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(3);
		expect(store.stale).toBe(false);
	});

	it('schedules a trailing read when the foreground returns during an in-flight read', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.invalidate(2);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(false);
		store.setVisible(false);
		store.setVisible(true);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(false);

		calls[1].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(false);
		calls[2].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(2);
		expect(store.stale).toBe(false);
		expect(store.loading).toBe(false);
	});

	it('retains same-owner data stale through disconnect and resets the revision baseline on reconnect', async () => {
		const { read, calls, store } = startedSidebar();
		const initial = sidebarResponse(10, ['run-a']);
		calls[0].deferred.resolve(initial);
		await flushMicrotasks();
		expect(store.generation).toBe(1);
		expect(store.ownerGeneration).toBe(1);

		store.setConnected(false);
		expect(store.snapshot).toBe(initial);
		expect(store.stale).toBe(true);
		expect(store.loading).toBe(false);
		expect(store.generation).toBe(1);
		expect(store.ownerGeneration).toBe(1);
		store.invalidate(11);
		expect(read).toHaveBeenCalledTimes(1);
		expect(store.stale).toBe(true);

		store.setConnected(true);
		expect(store.generation).toBe(2);
		expect(store.ownerGeneration).toBe(1);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(true);
		expect(store.snapshot).toBe(initial);

		const lower = sidebarResponse(3, ['run-b']);
		calls[1].deferred.resolve(lower);
		await flushMicrotasks();
		expect(store.snapshot).toBe(lower);
		expect(store.stale).toBe(false);
		expect(store.generation).toBe(2);
		expect(store.ownerGeneration).toBe(1);
		store.invalidate(3);
		expect(read).toHaveBeenCalledTimes(2);
	});

	it('accepts lower revisions after reconnect and trails a newer hint received during the read', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(10));
		await flushMicrotasks();

		store.setConnected(false);
		store.setConnected(true);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(true);
		store.invalidate(4);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(true);

		calls[1].deferred.resolve(sidebarResponse(3));
		await flushMicrotasks();
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.snapshot?.revision).toBe(3);
		expect(store.stale).toBe(true);

		calls[2].deferred.resolve(sidebarResponse(4));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(4);
		expect(store.stale).toBe(false);
		expect(store.loading).toBe(false);
	});

	it('aborts an in-flight read on disconnect and ignores its late resolution after reconnect', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.invalidate(2);
		expect(read).toHaveBeenCalledTimes(2);
		store.setConnected(false);
		expect(calls[1].signal.aborted).toBe(true);
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(true);
		expect(store.snapshot?.revision).toBe(1);

		store.setConnected(true);
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.stale).toBe(true);
		calls[1].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(1);
		expect(store.loading).toBe(true);
		expect(store.stale).toBe(true);

		const current = sidebarResponse(3);
		calls[2].deferred.resolve(current);
		await flushMicrotasks();
		expect(store.snapshot).toBe(current);
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
	});

	it('keeps the last good snapshot stale after a failed read and retries with bounded backoff', async () => {
		vi.useFakeTimers();
		const { read, calls, store } = startedSidebar();
		const initial = sidebarResponse(5);
		calls[0].deferred.resolve(initial);
		await flushMicrotasks();

		store.invalidate(6);
		expect(read).toHaveBeenCalledTimes(2);
		calls[1].deferred.reject(new Error('unavailable'));
		await flushMicrotasks();
		expect(store.snapshot).toBe(initial);
		expect(store.stale).toBe(true);
		expect(store.failed).toBe(true);
		expect(store.loading).toBe(false);
		expect(read).toHaveBeenCalledTimes(2);

		for (let index = 0; index < WORKFLOW_SIDEBAR_RETRY_DELAYS_MS.length; index += 1) {
			const delay = WORKFLOW_SIDEBAR_RETRY_DELAYS_MS[index];
			await vi.advanceTimersByTimeAsync(delay - 1);
			expect(read).toHaveBeenCalledTimes(2 + index);
			await vi.advanceTimersByTimeAsync(1);
			expect(read).toHaveBeenCalledTimes(3 + index);
			expect(store.failed).toBe(false);
			expect(store.loading).toBe(true);
			expect(store.stale).toBe(true);
			calls[2 + index].deferred.reject(new Error('still unavailable'));
			await flushMicrotasks();
			expect(store.failed).toBe(true);
			expect(store.loading).toBe(false);
			expect(store.snapshot).toBe(initial);
		}

		const exhaustedReads = 2 + WORKFLOW_SIDEBAR_RETRY_DELAYS_MS.length;
		expect(read).toHaveBeenCalledTimes(exhaustedReads);
		await vi.advanceTimersByTimeAsync(60_000);
		expect(read).toHaveBeenCalledTimes(exhaustedReads);

		store.retry();
		expect(read).toHaveBeenCalledTimes(exhaustedReads + 1);
		expect(store.loading).toBe(true);
		expect(store.failed).toBe(false);
		expect(store.stale).toBe(true);
		const refreshed = sidebarResponse(7);
		calls.at(-1)!.deferred.resolve(refreshed);
		await flushMicrotasks();
		expect(store.snapshot).toBe(refreshed);
		expect(store.stale).toBe(false);
		expect(store.failed).toBe(false);
	});

	it('keeps a pending retry timer when an invalidation arrives', async () => {
		vi.useFakeTimers();
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.invalidate(2);
		calls[1].deferred.reject(new Error('unavailable'));
		await flushMicrotasks();
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(true);

		store.invalidate(5);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(true);
		await vi.advanceTimersByTimeAsync(WORKFLOW_SIDEBAR_RETRY_DELAYS_MS[0]);
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.stale).toBe(true);

		calls[2].deferred.resolve(sidebarResponse(5));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(5);
		expect(store.stale).toBe(false);
		expect(store.failed).toBe(false);
	});

	it('retains failure state without a snapshot and recovers on explicit retry', async () => {
		vi.useFakeTimers();
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.reject(new Error('offline'));
		await flushMicrotasks();
		expect(store.snapshot).toBeNull();
		expect(store.stale).toBe(true);
		expect(store.failed).toBe(true);
		expect(store.loading).toBe(false);

		store.retry();
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.loading).toBe(true);
		expect(store.failed).toBe(false);
		expect(store.stale).toBe(true);
		const loaded = sidebarResponse(1);
		calls[1].deferred.resolve(loaded);
		await flushMicrotasks();
		expect(store.snapshot).toBe(loaded);
		expect(store.stale).toBe(false);
		expect(store.failed).toBe(false);
	});

	it('remembers retry and foreground state while hidden or disconnected', async () => {
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.setVisible(false);
		store.retry();
		expect(read).toHaveBeenCalledTimes(1);
		expect(store.stale).toBe(true);
		store.setVisible(true);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(true);
		calls[1].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		expect(store.stale).toBe(false);

		store.setConnected(false);
		expect(store.stale).toBe(true);
		store.retry();
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.stale).toBe(true);
		store.setConnected(true);
		expect(read).toHaveBeenCalledTimes(3);
		expect(store.stale).toBe(true);
		calls[2].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		expect(store.stale).toBe(false);
	});

	it('cancels a pending retry while hidden and refreshes immediately on reveal', async () => {
		vi.useFakeTimers();
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.reject(new Error('offline'));
		await flushMicrotasks();
		expect(read).toHaveBeenCalledTimes(1);

		store.setVisible(false);
		await vi.advanceTimersByTimeAsync(60_000);
		expect(read).toHaveBeenCalledTimes(1);
		expect(store.stale).toBe(true);

		store.setVisible(true);
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.failed).toBe(false);
		expect(store.stale).toBe(true);
		calls[1].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(1);
		expect(store.stale).toBe(false);
	});

	it('cancels pending retry timers and in-flight reads when the owner changes', async () => {
		vi.useFakeTimers();
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.reject(new Error('offline'));
		await flushMicrotasks();

		store.setOwner('owner-b');
		expect(read).toHaveBeenCalledTimes(2);
		expect(store.failed).toBe(false);
		expect(store.stale).toBe(false);
		expect(store.ownerGeneration).toBe(2);
		await vi.advanceTimersByTimeAsync(60_000);
		expect(read).toHaveBeenCalledTimes(2);
		calls[1].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(1);
	});

	it('cancels reads and timers on dispose and ignores late resolutions', async () => {
		vi.useFakeTimers();
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();

		store.invalidate(2);
		expect(read).toHaveBeenCalledTimes(2);
		store.dispose();
		expect(calls[1].signal.aborted).toBe(true);
		expect(store.snapshot).toBeNull();
		expect(store.loading).toBe(false);
		expect(store.stale).toBe(false);
		expect(store.failed).toBe(false);

		calls[1].deferred.resolve(sidebarResponse(2));
		await flushMicrotasks();
		expect(store.snapshot).toBeNull();

		store.setOwner('owner-b');
		store.setVisible(true);
		store.setConnected(true);
		store.invalidate(3);
		store.retry();
		store.dispose();
		expect(read).toHaveBeenCalledTimes(2);
	});

	it('cancels a scheduled retry timer on dispose', async () => {
		vi.useFakeTimers();
		const { read, calls, store } = startedSidebar();
		calls[0].deferred.reject(new Error('offline'));
		await flushMicrotasks();

		store.dispose();
		await vi.advanceTimersByTimeAsync(60_000);
		expect(read).toHaveBeenCalledTimes(1);
	});
});

describe('shared sidebar order refresh', () => {
	it('keeps chat-only refreshes local', async () => {
		const { store, calls } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		expect(await store.refreshOrder()).toBe(true);
		expect(calls).toHaveLength(1);
	});
	it('coalesces queued reads and applies same-revision pins to the tail without traversing history', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		const head = { ...sidebarResponse(1, ['run']), hasMoreTerminal: true };
		calls[0].deferred.resolve(head);
		await flushMicrotasks();
		calls[1].deferred.resolve(sidebarResponse(1, ['older']));
		await flushMicrotasks();
		const updated = store.refreshOrder();
		expect(store.refreshOrder()).toBe(updated);
		await flushMicrotasks();
		expect(calls).toHaveLength(3);
		const orders = { normal: ['fresh', 'run'], pinned: ['older'], archived: [] };
		calls[2].deferred.resolve({ ...head, orders });
		expect(await updated).toBe(true);
		expect(store.snapshot?.orders).toEqual(orders);
		expect(store.snapshot?.runs[1]).toMatchObject({ runId: 'older', isPinned: true });
		expect(store.snapshot?.hasMoreTerminal).toBe(false);
		await vi.advanceTimersByTimeAsync(60000);
		expect(calls).toHaveLength(3);
	});
	it('awaits a new head after the active read and continues the cold history cursor', async () => {
		const { store, calls, read } = startedSidebar();
		const head = { ...sidebarResponse(1, ['run']), hasMoreTerminal: true };
		calls[0].deferred.resolve(head);
		await flushMicrotasks();
		const refreshed = store.refreshOrder();
		calls[1].deferred.resolve({ ...sidebarResponse(1, ['middle']), hasMoreTerminal: true });
		await flushMicrotasks();
		expect(read.mock.calls[2][1]).toBeUndefined();
		const orders = { normal: ['run', 'fresh', 'older'], pinned: ['middle'], archived: [] };
		calls[2].deferred.resolve({ ...head, orders });
		expect(await refreshed).toBe(true);
		expect(read.mock.calls[3][1]).toBe(2);
		expect(store.snapshot?.runs[1].isPinned).toBe(true);
		calls[3].deferred.resolve(sidebarResponse(1, ['older']));
		await flushMicrotasks();
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['run', 'middle', 'older']);
		expect(store.snapshot?.runs[1].isPinned).toBe(true);
		expect(calls).toHaveLength(4);
	});
	it('fences a queued order change behind an older read and cancels both on owner switch', async () => {
		const { store, calls } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1, ['run']));
		await flushMicrotasks();
		const active = store.refreshOrder();
		await flushMicrotasks();
		const queued = store.refreshOrder();
		expect(queued).not.toBe(active);
		store.setOwner('other');
		expect(await active).toBe(false);
		expect(await queued).toBe(false);
		calls[1].deferred.resolve(sidebarResponse(1, ['stale']));
		calls[2].deferred.resolve(sidebarResponse(1, ['current']));
		await flushMicrotasks();
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['current']);
	});
	it('rejects an older response without overwriting the current order', async () => {
		const { store, calls } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(3, ['run']));
		await flushMicrotasks();
		const refresh = store.refreshOrder();
		await flushMicrotasks();
		calls[1].deferred.resolve(sidebarResponse(2, ['old']));
		expect(await refresh).toBe(false);
		expect(store.snapshot?.orders.normal).toEqual(['run']);
	});
});

describe('sidebar history paging', () => {
	it('advances by rows received, deduplicates overlapping pages and publishes the first page before the tail', async () => {
		const { store, read, calls } = startedSidebar();
		const first = { ...sidebarResponse(4, ['a', 'b']), hasMoreTerminal: true };
		calls[0].deferred.resolve(first);
		await flushMicrotasks();
		expect(store.snapshot?.runs).toEqual(first.runs);
		expect(read.mock.calls[1][1]).toBe(2);
		calls[1].deferred.resolve({ ...sidebarResponse(4, ['b', 'c']), hasMoreTerminal: true });
		await flushMicrotasks();
		expect(read.mock.calls[2][1]).toBe(4);
		calls[2].deferred.resolve(sidebarResponse(4, ['d']));
		await flushMicrotasks();
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['a', 'b', 'c', 'd']);
		expect(store.snapshot?.orders).toEqual(first.orders);
		expect(store.snapshot?.hasMoreTerminal).toBe(false);
	});
	it.each([
		{ ...sidebarResponse(5, []), hasMoreTerminal: true },
		{ ...sidebarResponse(5, ['a']), hasMoreTerminal: true },
	])('retains older rows alongside the new head on stalled pages', async (page) => {
		const { store, calls } = startedSidebar();
		const baseline = sidebarResponse(3, ['old']);
		calls[0].deferred.resolve(baseline);
		await flushMicrotasks();
		store.invalidate(5);
		calls[1].deferred.resolve({ ...sidebarResponse(5, ['a']), hasMoreTerminal: true });
		await flushMicrotasks();
		calls[2].deferred.resolve(page);
		await flushMicrotasks();
		expect(store.failed).toBe(true);
		expect(store.stale).toBe(true);
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['a', 'old']);
		store.retry();
		calls[3].deferred.resolve(sidebarResponse(7, ['fresh']));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(7);
	});
	it('cancels outstanding pages when the owner changes', async () => {
		const { store, calls } = startedSidebar();
		calls[0].deferred.resolve({ ...sidebarResponse(1, ['a']), hasMoreTerminal: true });
		await flushMicrotasks();
		store.setOwner('next');
		expect(calls[1].signal.aborted).toBe(true);
		calls[1].deferred.resolve({ ...sidebarResponse(1, ['b']), hasMoreTerminal: true });
		calls[2].deferred.resolve(sidebarResponse(2, ['new']));
		await flushMicrotasks();
		expect(calls).toHaveLength(3);
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['new']);
	});
});

describe('live updates during history refresh', () => {
	it('waits for missing registered rows even when the first page reports no continuation', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		const runIds = ['live', 'older'];
		calls[0].deferred.resolve({ ...sidebarResponse(1, ['live', 'deleted']), runIds });
		await flushMicrotasks();
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['live']);
		expect(store.snapshot?.hasMoreTerminal).toBe(true);
		await vi.advanceTimersByTimeAsync(1000);
		calls[1].deferred.resolve({ ...sidebarResponse(1, runIds), runIds });
		await flushMicrotasks();
		expect(store.snapshot?.hasMoreTerminal).toBe(false);
	});
	it('refreshes confirmed links behind a full head without a timestamp or roster change', async () => {
		vi.useFakeTimers();
		const { store, calls, read } = startedSidebar();
		const runIds = Array.from({ length: 257 }, (_, i) => String(i));
		const head = (revision: number) => ({
			...sidebarResponse(revision, runIds.slice(0, 256)),
			runIds,
			hasMoreTerminal: true,
		});
		calls[0].deferred.resolve(head(1));
		await flushMicrotasks();
		calls[1].deferred.resolve(sidebarResponse(1, ['256']));
		await flushMicrotasks();
		for (let revision = 2; revision <= 6; revision++) {
			store.invalidate(revision);
			const live = head(revision);
			live.runs[0].journalVersion = revision;
			calls.at(-1)!.deferred.resolve(live);
			await flushMicrotasks();
			expect(store.snapshot?.runs[0].journalVersion).toBe(revision);
			expect(store.snapshot?.hasMoreTerminal).toBe(false);
		}
		expect(calls).toHaveLength(7);
		await vi.advanceTimersByTimeAsync(1000);
		calls[7].deferred.resolve(head(6));
		await flushMicrotasks();
		expect(read.mock.calls[8][1]).toBe(256);
		const tail = sidebarResponse(6, ['256']);
		tail.runs[0].links = [{ operationId: 'launch', attempt: 1, chatId: 'child', attemptCount: 1 }];
		calls[8].deferred.resolve(tail);
		await flushMicrotasks();
		expect(store.snapshot?.runs[256]).toEqual(tail.runs[0]);
		await vi.advanceTimersByTimeAsync(5000);
		expect(calls).toHaveLength(9);
	});

	it('publishes every single-page result under registry churn and bounds follow-up reads', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		for (let revision = 1; revision <= 20; revision++) {
			store.refreshRegistry();
			calls[revision - 1].deferred.resolve(sidebarResponse(revision, ['live']));
			await flushMicrotasks();
			expect(store.snapshot?.revision).toBe(revision);
			expect(store.snapshot?.runs[0].runId).toBe('live');
			expect(store.stale).toBe(false);
			expect(store.ownershipPending).toBe(true);
			await vi.advanceTimersByTimeAsync(249);
			expect(calls).toHaveLength(revision);
			await vi.advanceTimersByTimeAsync(1);
		}
		calls[20].deferred.resolve(sidebarResponse(20, ['live']));
		await vi.advanceTimersByTimeAsync(5000);
		expect(store.ownershipPending).toBe(false);
		expect(calls).toHaveLength(21);
	});

	it('keeps the pending ownership timer when another mutation overlaps an unpaged invalidation', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		store.refreshRegistry();
		calls[0].deferred.resolve(sidebarResponse(1, ['run']));
		await vi.advanceTimersByTimeAsync(100);
		expect(store.ownershipPending).toBe(true);
		expect(calls).toHaveLength(1);

		store.invalidate(2);
		expect(calls).toHaveLength(2);
		store.refreshRegistry();
		const before = sidebarResponse(2, ['run']);
		before.runs[0].ownedChatIds = ['parent'];
		calls[1].deferred.resolve(before);
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(2);
		expect(store.snapshot?.runs[0].ownedChatIds).toEqual(['parent']);
		expect(store.stale).toBe(false);
		expect(store.ownershipPending).toBe(true);

		await vi.advanceTimersByTimeAsync(149);
		expect(calls).toHaveLength(2);
		await vi.advanceTimersByTimeAsync(1);
		expect(calls).toHaveLength(3);
		expect(store.ownershipPending).toBe(true);
		const after = sidebarResponse(2, ['run']);
		after.runs[0].ownedChatIds = ['parent', 'child'];
		calls[2].deferred.resolve(after);
		await flushMicrotasks();
		expect(store.snapshot?.runs[0].ownedChatIds).toEqual(['parent', 'child']);
		expect(store.ownershipPending).toBe(false);
		expect(store.stale).toBe(false);
		await vi.advanceTimersByTimeAsync(5000);
		expect(calls).toHaveLength(3);
	});

	it('advances live and historical rows when registry events overlap every head and tail', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		for (let revision = 1; revision <= 5; revision++) {
			const head = {
				...sidebarResponse(revision, ['live']),
				runIds: ['live', 'older'],
				hasMoreTerminal: true,
			};
			head.runs[0].journalVersion = revision;
			store.refreshRegistry();
			calls.at(-1)!.deferred.resolve(head);
			await flushMicrotasks();
			expect(store.snapshot?.runs[0].journalVersion).toBe(revision);
			expect(store.stale).toBe(false);
			const tail = sidebarResponse(revision, ['older']);
			tail.runs[0].journalVersion = revision;
			store.refreshRegistry();
			calls.at(-1)!.deferred.resolve(tail);
			await flushMicrotasks();
			expect(store.snapshot?.runs[1].journalVersion).toBe(revision);
			expect(store.stale).toBe(false);
			expect(store.ownershipPending).toBe(true);
			await vi.advanceTimersByTimeAsync(999);
			expect(calls).toHaveLength(revision * 2);
			await vi.advanceTimersByTimeAsync(1);
		}
		calls.at(-1)!.deferred.resolve(sidebarResponse(6, ['live', 'older']));
		await vi.advanceTimersByTimeAsync(5000);
		expect(store.ownershipPending).toBe(false);
		expect(calls).toHaveLength(11);
	});

	it('accepts a fresh order while ownership is still pending', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1, ['a', 'b']));
		await flushMicrotasks();
		const order = store.refreshOrder();
		await flushMicrotasks();
		store.refreshRegistry();
		calls[1].deferred.resolve(sidebarResponse(1, ['b', 'a']));
		expect(await order).toBe(true);
		expect(store.snapshot?.orders.normal).toEqual(['b', 'a']);
		expect(store.ownershipPending).toBe(true);
		expect(store.stale).toBe(false);
		await vi.advanceTimersByTimeAsync(250);
		calls[2].deferred.resolve(sidebarResponse(1, ['b', 'a']));
		await flushMicrotasks();
		expect(store.ownershipPending).toBe(false);
	});

	it('keeps cached ownership guarded across reconnect until the historical page arrives', async () => {
		const { store, calls } = startedSidebar();
		const runIds = Array.from({ length: 257 }, (_, i) => String(i));
		const head = { ...sidebarResponse(1, runIds.slice(0, 256)), runIds, hasMoreTerminal: true };
		const tail = sidebarResponse(1, ['256']);
		tail.runs[0].ownedChatIds = ['old'];
		calls[0].deferred.resolve(head);
		await flushMicrotasks();
		calls[1].deferred.resolve(tail);
		await flushMicrotasks();
		store.setConnected(false);
		expect(store.stale).toBe(true);
		expect(store.ownershipPending).toBe(true);
		store.setConnected(true);
		calls[2].deferred.resolve(head);
		await flushMicrotasks();
		expect(store.snapshot?.runs[256].ownedChatIds).toEqual(['old']);
		expect(store.stale).toBe(false);
		expect(store.ownershipPending).toBe(true);
		calls[3].deferred.resolve(sidebarResponse(1, ['256']));
		await flushMicrotasks();
		expect(store.snapshot?.runs[256].ownedChatIds).toEqual([]);
		expect(store.ownershipPending).toBe(false);
	});

	it('backs off after a real failure even when a registry event arrives during the read', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		store.refreshRegistry();
		calls[0].deferred.reject(new Error('offline'));
		await vi.advanceTimersByTimeAsync(999);
		expect(store.stale).toBe(true);
		expect(store.failed).toBe(true);
		expect(store.ownershipPending).toBe(true);
		expect(calls).toHaveLength(1);
		await vi.advanceTimersByTimeAsync(1);
		calls[1].deferred.resolve(sidebarResponse(1, ['live']));
		await flushMicrotasks();
		expect(store.stale).toBe(false);
		expect(store.ownershipPending).toBe(false);
	});

	it('keeps membership stale through a superseded historical read and a same-revision replacement', async () => {
		vi.useFakeTimers();
		const { store, calls } = startedSidebar();
		const head = {
			...sidebarResponse(1, ['head']),
			runIds: ['head', 'older'],
			hasMoreTerminal: true,
		};
		calls[0].deferred.resolve(head);
		await flushMicrotasks();
		store.refreshRegistry();
		calls[1].deferred.resolve(sidebarResponse(1, ['older']));
		await flushMicrotasks();
		expect(store.ownershipPending).toBe(true);
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['head', 'older']);
		await vi.advanceTimersByTimeAsync(1000);
		calls[2].deferred.resolve(head);
		await flushMicrotasks();
		expect(store.ownershipPending).toBe(true);
		const tail = sidebarResponse(1, ['older']);
		tail.runs[0].ownedChatIds = ['child'];
		calls[3].deferred.resolve(tail);
		await flushMicrotasks();
		expect(store.ownershipPending).toBe(false);
		expect(store.snapshot?.runs[1].ownedChatIds).toEqual(['child']);
	});

	it('finishes cold paging through registry churn and coalesces one guarded catch-up pass', async () => {
		vi.useFakeTimers();
		const { store, read, calls } = startedSidebar();
		const runIds = Array.from({ length: 16 }, (_, i) => String(i));
		const page = (index: number) => ({
			...sidebarResponse(1, [String(index)]),
			...(index === 0 ? { runIds } : {}),
			hasMoreTerminal: index < runIds.length - 1,
		});
		let next = 0;
		for (let request = 0; request < 24 && next < runIds.length; request++) {
			const offset = read.mock.calls[request][1] ?? 0;
			if (offset || next === 0) expect(offset).toBe(next++);
			store.refreshRegistry();
			calls[request].deferred.resolve(page(offset));
			await flushMicrotasks();
			expect(store.ownershipPending).toBe(true);
			expect(store.stale).toBe(false);
		}
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(runIds);
		const firstPass = calls.length;
		expect(firstPass).toBeLessThanOrEqual(20);
		for (let index = 0; index < 50; index++) store.refreshRegistry();
		await vi.advanceTimersByTimeAsync(999);
		expect(calls).toHaveLength(firstPass);
		await vi.advanceTimersByTimeAsync(1);
		for (let index = 0; index < runIds.length; index++) {
			expect(store.ownershipPending).toBe(true);
			expect(store.stale).toBe(false);
			const fresh = page(index);
			fresh.runs[0].ownedChatIds = ['current'];
			calls[firstPass + index].deferred.resolve(fresh);
			await flushMicrotasks();
		}
		expect(store.ownershipPending).toBe(false);
		expect(store.snapshot?.runs.every((run) => run.ownedChatIds[0] === 'current')).toBe(true);
		store.refreshRegistry();
		expect(store.ownershipPending).toBe(true);
		await vi.advanceTimersByTimeAsync(249);
		store.refreshRegistry();
		expect(calls).toHaveLength(firstPass + runIds.length);
		await vi.advanceTimersByTimeAsync(1);
		expect(calls).toHaveLength(firstPass + runIds.length + 1);
	});

	it('skips registry reads for an empty workflow roster', async () => {
		const { store, calls } = startedSidebar();
		calls[0].deferred.resolve(sidebarResponse(1));
		await flushMicrotasks();
		store.refreshRegistry();
		await flushMicrotasks();
		expect(calls).toHaveLength(1);
		expect(store.stale).toBe(false);
	});

	it('merges large history in batches and removes a deleted older run during sustained updates', async () => {
		vi.useFakeTimers();
		const { store, calls, read } = startedSidebar();
		const ids = Array.from({ length: 4096 }, (_, i) => String(i));
		const head = (revision: number) => ({
			...sidebarResponse(revision, ids.slice(0, 256)),
			runIds: revision < 5 ? ids : ids.filter((id) => id !== '300'),
			hasMoreTerminal: true,
		});
		calls[0].deferred.resolve(head(1));
		await flushMicrotasks();
		let publications = 0;
		for (let page = 1; page < 16; page++) {
			const offset = page * 256;
			expect(read.mock.calls.at(-1)?.[1]).toBe(offset);
			const previous = store.snapshot;
			store.invalidate(page + 1);
			calls.at(-1)!.deferred.resolve({
				...sidebarResponse(page + 1, ids.slice(offset, offset + 256)),
				hasMoreTerminal: page < 15,
			});
			await flushMicrotasks();
			if (previous !== store.snapshot) publications++;
			if (read.mock.calls.at(-1)?.[1] === undefined) {
				calls.at(-1)!.deferred.resolve(head(page + 1));
				await flushMicrotasks();
			}
			if (page === 1) expect(store.snapshot?.runs.some((run) => run.runId === '300')).toBe(true);
			if (page >= 7) expect(store.snapshot?.runs.some((run) => run.runId === '300')).toBe(false);
		}
		expect(publications).toBeLessThanOrEqual(4);
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(head(16).runIds);
		expect(store.snapshot?.hasMoreTerminal).toBe(false);
		const requests = calls.length;
		await vi.advanceTimersByTimeAsync(999);
		expect(calls).toHaveLength(requests);
		await vi.advanceTimersByTimeAsync(1);
		expect(calls).toHaveLength(requests + 1);
	});
	it('exposes older runs from cold startup while every history request is invalidated', async () => {
		const { store, calls, read } = startedSidebar();
		const head = (revision: number) => ({
			...sidebarResponse(revision, ['live']),
			runs: [{ ...sidebarRun('live'), journalVersion: revision }],
			hasMoreTerminal: true,
		});
		calls[0].deferred.resolve(head(1));
		await flushMicrotasks();
		for (let offset = 1; offset <= 3; offset++) {
			expect(read.mock.calls.at(-1)?.[1]).toBe(offset);
			store.invalidate(offset + 1);
			calls.at(-1)!.deferred.resolve({
				...sidebarResponse(offset + 1, [`older-${offset}`]),
				hasMoreTerminal: offset < 3,
			});
			await flushMicrotasks();
			expect(store.snapshot?.runs.find((run) => run.runId === `older-${offset}`)?.name).toBe(
				`Synthetic run older-${offset}`,
			);
			calls.at(-1)!.deferred.resolve(head(offset + 1));
			await flushMicrotasks();
			expect(store.snapshot?.runs[0].journalVersion).toBe(offset + 1);
		}
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual([
			'live',
			'older-1',
			'older-2',
			'older-3',
		]);
		expect(store.snapshot?.hasMoreTerminal).toBe(true);
	});
	it('publishes new heads while coalescing older reads and prunes only after a coherent pass', async () => {
		vi.useFakeTimers();
		const { store, calls, read } = startedSidebar();
		const head = (revision: number) => ({
			...sidebarResponse(revision, [`live-${revision}`]),
			hasMoreTerminal: true,
		});
		calls[0].deferred.resolve(head(1));
		await flushMicrotasks();
		calls[1].deferred.resolve({ ...sidebarResponse(1, ['middle']), hasMoreTerminal: true });
		await flushMicrotasks();
		calls[2].deferred.resolve(sidebarResponse(1, ['old']));
		await flushMicrotasks();
		for (let revision = 2; revision <= 12; revision++) {
			store.invalidate(revision);
			calls.at(-1)!.deferred.resolve(head(revision));
			await flushMicrotasks();
			expect(store.snapshot?.runs[0].runId).toBe(`live-${revision}`);
			expect(store.snapshot?.runs.at(-1)?.runId).toBe('old');
		}
		expect(read).toHaveBeenCalledTimes(14);
		await vi.advanceTimersByTimeAsync(1000);
		calls[14].deferred.resolve(head(12));
		await flushMicrotasks();
		calls[15].deferred.resolve({ ...sidebarResponse(13, ['shifted']), hasMoreTerminal: true });
		await flushMicrotasks();
		expect(store.failed).toBe(false);
		expect(store.snapshot?.runs.map((run) => run.runId)).toContain('shifted');
		expect(store.snapshot?.runs.map((run) => run.runId)).toContain('old');
		expect(read).toHaveBeenCalledTimes(17);
		store.invalidate(13);
		calls[16].deferred.resolve(head(13));
		await flushMicrotasks();
		expect(store.snapshot?.revision).toBe(13);
		calls[17].deferred.resolve(sidebarResponse(13, ['remaining']));
		await flushMicrotasks();
		expect(store.snapshot?.hasMoreTerminal).toBe(true);
		await vi.advanceTimersByTimeAsync(1000);
		calls[18].deferred.resolve(head(13));
		await flushMicrotasks();
		calls[19].deferred.resolve(sidebarResponse(13, ['remaining']));
		await flushMicrotasks();
		expect(store.snapshot?.runs.map((run) => run.runId)).toEqual(['live-13', 'remaining']);
		await vi.advanceTimersByTimeAsync(60000);
		expect(read).toHaveBeenCalledTimes(20);
	});
});
