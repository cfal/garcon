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
	};
}

function sidebarResponse(
	revision: number,
	runIds: readonly string[] = [],
): WorkflowSidebarResponse {
	return {
		revision,
		runs: runIds.map(sidebarRun),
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

afterEach(() => {
	for (const store of stores) store.dispose();
	stores.length = 0;
	vi.useRealTimers();
	vi.restoreAllMocks();
});

describe('WorkflowSidebar', () => {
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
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
		const { read, calls } = controlledRead();
		const store = createStore(read);
		store.setOwner('owner-a');
		store.setVisible(true);
		store.setConnected(true);
		calls[0].deferred.reject(new Error('offline'));
		await flushMicrotasks();

		store.dispose();
		await vi.advanceTimersByTimeAsync(60_000);
		expect(read).toHaveBeenCalledTimes(1);
	});
});
