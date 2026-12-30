import { afterEach, describe, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import { overwriteGetLocale } from '$lib/paraglide/runtime.js';
import type { ExecutorSnapshot } from '$shared/executors';
import {
	ExecutorsStore,
	executorStatus,
	localizeExecutorLabels,
} from '../executors-store.svelte.ts';
import { localExecutor, remoteExecutor } from './fixtures';

afterEach(() => { vi.useRealTimers(); });

describe('ExecutorsStore', () => {
	it('keeps primary readiness, capabilities, and context keys stable across bulk-only loss', () => {
		const executors = new ExecutorsStore();
		const remote = { ...remoteExecutor, executorServices: localExecutor.executorServices };
		executors.applySnapshot([localExecutor, remote]);
		const gitContext = executors.gitContextKey(remote.id);
		const pathContext = executors.pathContextKey(remote.id);
		for (const availability of ['connecting', 'reconnecting', 'offline', 'ready'] as const) {
			executors.applySnapshot([localExecutor, { ...remote, bulk: { availability, lastError: null } }]);
			expect(executors.isReady(remote.id)).toBe(true);
			expect(executors.filesAvailable(remote.id)).toBe(true);
			expect(executors.gitAvailable(remote.id)).toBe(true);
			expect(executors.gitContextKey(remote.id)).toBe(gitContext);
			expect(executors.pathContextKey(remote.id)).toBe(pathContext);
			expect(executors.get('local')?.bulk).toBeNull();
		}
	});

	it('changes path context only for the affected executor, including missed disconnects', () => {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor, remoteExecutor]);
		const local = executors.pathContextKey('local');
		const initial = executors.pathContextKey(remoteExecutor.id);
		executors.applySnapshot([localExecutor, { ...remoteExecutor, label: 'Renamed' }]);
		expect(executors.pathContextKey(remoteExecutor.id)).toBe(initial);
		for (const change of [{ instanceId: 'replacement' }, { projectBasePath: '/' }, { availability: 'offline' as const }]) {
			executors.applySnapshot([localExecutor, { ...remoteExecutor, ...change }]);
			expect(executors.pathContextKey(remoteExecutor.id)).not.toBe(initial);
			expect(executors.pathContextKey('local')).toBe(local);
		}
	});

	it('keeps Local usable before discovery and after an isolated discovery failure', async () => {
		const executors = new ExecutorsStore(async () => { throw new Error('Discovery failed'); });
		expect(executors.isReady()).toBe(true);
		expect(executors.isReady(remoteExecutor.id)).toBe(false);
		expect(executors.executors.map((executor) => executor.id)).toEqual(['local']);
		expect(executors.hasSnapshot).toBe(false);
		await executors.refresh();
		expect(executors.error).toBe('Discovery failed');
		expect(executors.isReady('local')).toBe(true);
		executors.applySnapshot([{ ...localExecutor, availability: 'offline' }]);
		expect(executors.hasSnapshot).toBe(true);
		expect(executors.isReady('local')).toBe(false);
	});

	it('reports directory creation as each executor reports it, independent of readiness', () => {
		const executors = new ExecutorsStore();
		expect(executors.filesAvailable('local')).toBe(true);
		expect(executors.supportsDirectoryCreation('local')).toBe(false);
		const services = localExecutor.executorServices;
		executors.applySnapshot([
			localExecutor,
			{ ...remoteExecutor, executorServices: { ...services, directoryCreation: false, browser: false, scriptEvaluation: false } },
		]);
		expect(executors.supportsDirectoryCreation('local')).toBe(true);
		expect(executors.filesAvailable(remoteExecutor.id)).toBe(true);
		expect(executors.supportsDirectoryCreation(remoteExecutor.id)).toBe(false);
		executors.applySnapshot([
			localExecutor,
			{ ...remoteExecutor, availability: 'reconnecting', executorServices: services },
		]);
		expect(executors.filesAvailable(remoteExecutor.id)).toBe(false);
		expect(executors.supportsDirectoryCreation(remoteExecutor.id)).toBe(true);
		expect(executors.supportsDirectoryCreation('99999999-9999-4999-8999-999999999999')).toBe(false);
	});

	it('keeps unknown targets unavailable and removes deleted executors', () => {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor, remoteExecutor]);
		expect(executors.isReady()).toBe(true);
		expect(executors.isReady(remoteExecutor.id)).toBe(true);
		executors.applySnapshot([localExecutor]);
		expect(executors.get(remoteExecutor.id)).toBeUndefined();
		expect(executors.isReady(remoteExecutor.id)).toBe(false);
		expect(executors.label(remoteExecutor.id)).toBe('Unavailable executor');
		expect(executors.filesAvailable(remoteExecutor.id)).toBe(false);
		expect(executors.gitAvailable(remoteExecutor.id)).toBe(false);
		executors.applySnapshot([localExecutor, { ...remoteExecutor, id: '33333333-3333-4333-8333-333333333333' }]);
		expect(executors.isReady(remoteExecutor.id)).toBe(false);
	});

	it('rejects credential-bearing snapshots without replacing the current list', () => {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor]);
		expect(() => executors.applySnapshot([{ ...remoteExecutor, secret: 'private' }])).toThrow();
		expect(() => executors.applySnapshot([{ ...remoteExecutor, connectionUrl: 'private' }])).toThrow();
		expect(executors.executors).toEqual([localExecutor]);
	});

	it('coalesces refreshes and ignores an HTTP result older than a pushed snapshot', async () => {
		const response = Promise.withResolvers<readonly ExecutorSnapshot[]>();
		const read = vi.fn(() => response.promise);
		const executors = new ExecutorsStore(read);
		const first = executors.refresh();
		const second = executors.refresh();
		executors.applySnapshot([localExecutor, remoteExecutor]);
		response.resolve([localExecutor]);
		await first;
		await second;
		expect(read).toHaveBeenCalledTimes(1);
		expect(executors.executors).toEqual([localExecutor, remoteExecutor]);
		expect(executors.loading).toBe(false);
	});

	it('preserves pushed readiness when an older HTTP request fails', async () => {
		const response = Promise.withResolvers<readonly ExecutorSnapshot[]>();
		const executors = new ExecutorsStore(() => response.promise);
		const pending = executors.refresh();
		executors.applySnapshot([remoteExecutor]);
		response.reject(new Error('Disconnected'));
		await pending;
		expect(executors.error).toBeNull();
		expect(executors.isReady(remoteExecutor.id)).toBe(true);
	});

	it('distinguishes disabled, waiting, and offline states', () => {
		expect(executorStatus({ ...remoteExecutor, enabled: false })).toBe('Disabled');
		expect(executorStatus({ ...remoteExecutor, availability: 'offline' })).toBe('Waiting for connection');
		expect(executorStatus({ ...remoteExecutor, availability: 'reconnecting' })).toBe('Reconnecting');
		expect(executorStatus({ ...remoteExecutor, direction: 'controller-connects', availability: 'offline' })).toBe('Offline');
	});
});

it.each([true, false])('bounds inventory retries with warm snapshot %s', async warm => {
	vi.useFakeTimers();
	const read = vi.fn().mockRejectedValue(new TypeError('offline'));
	const store = new ExecutorsStore(read);
	if (warm) store.applySnapshot([localExecutor]);
	await store.refresh();
	await vi.advanceTimersByTimeAsync(30_000);
	expect(read).toHaveBeenCalledTimes(5);
	expect(store.hasSnapshot).toBe(warm);
	store.applySnapshot([localExecutor]);
	await store.refresh();
	store.destroy();
	await vi.advanceTimersByTimeAsync(2_000);
	expect(read).toHaveBeenCalledTimes(6);
});

it('fences a replaced read through settlement', async () => {
	const stale = Promise.withResolvers<ExecutorSnapshot[]>();
	const fresh = Promise.withResolvers<ExecutorSnapshot[]>();
	const read = vi.fn().mockReturnValueOnce(stale.promise).mockReturnValueOnce(fresh.promise);
	const store = new ExecutorsStore(read);
	const old = store.refresh();
	const current = store.refresh({ supersedeStartedBefore: Date.now() + 1 });
	expect(read).toHaveBeenNthCalledWith(1, { signal: expect.objectContaining({ aborted: true }) });
	stale.resolve([localExecutor]);
	await old;
	expect(store.loading).toBe(true);
	expect(store.hasSnapshot).toBe(false);
	fresh.resolve([localExecutor, remoteExecutor]);
	await current;
	expect(store.hasRemoteExecutors).toBe(true);
});

it('loads inventory through the abortable HTTP adapter', async () => {
	const fetchInventory = vi.fn().mockResolvedValue(Response.json({ executors: [localExecutor] }));
	vi.stubGlobal('fetch', fetchInventory);
	try {
		const store = new ExecutorsStore();
		await store.refresh();
		expect(store.error).toBeNull();
		expect(store.hasSnapshot).toBe(true);
		expect(fetchInventory).toHaveBeenCalledWith('/api/v1/executors', expect.objectContaining({ signal: expect.any(AbortSignal) }));
		store.destroy();
	} finally { vi.unstubAllGlobals(); }
});

it('resets an exhausted retry budget for a new external refresh', async () => {
	vi.useFakeTimers();
	const read = vi.fn().mockRejectedValue(new TypeError('offline'));
	const store = new ExecutorsStore(read);
	for (const count of [5, 10]) {
		await store.refresh();
		await vi.advanceTimersByTimeAsync(30_000);
		expect(read).toHaveBeenCalledTimes(count);
	}
	store.destroy();
});

it('does not renew the retry budget when an external refresh joins a retry', async () => {
	vi.useFakeTimers();
	const retry = Promise.withResolvers<ExecutorSnapshot[]>();
	const failure = new TypeError('offline');
	const read = vi.fn().mockRejectedValueOnce(failure).mockReturnValueOnce(retry.promise).mockRejectedValue(failure);
	const store = new ExecutorsStore(read);
	await store.refresh();
	await vi.advanceTimersByTimeAsync(1_000);
	expect(read).toHaveBeenCalledTimes(2);
	const joined = store.refresh();
	retry.reject(failure);
	await joined;
	await vi.advanceTimersByTimeAsync(30_000);
	expect(read).toHaveBeenCalledTimes(5);
	store.destroy();
});

it('names the controller machine in the chosen language', () => {
	overwriteGetLocale(() => 'ja');
	try {
		const translated = m.executors_local({}, { locale: 'ja' });
		expect(translated).not.toBe(localExecutor.label);
		const store = new ExecutorsStore();
		expect(store.label('local')).toBe(translated);
		store.applySnapshot([localExecutor, remoteExecutor]);
		expect(store.executors.map((executor) => executor.label)).toEqual([
			translated,
			remoteExecutor.label,
		]);
	} finally {
		overwriteGetLocale(() => 'en');
	}
});

it('keeps the server Local label when a remote executor uses the translated name', () => {
	const translated = 'Controller machine';
	expect(
		localizeExecutorLabels(
			[localExecutor, { ...remoteExecutor, label: ` ${translated.toUpperCase()} ` }],
			translated,
		).map((executor) => executor.label),
	).toEqual([localExecutor.label, ` ${translated.toUpperCase()} `]);
	expect(localizeExecutorLabels([localExecutor, remoteExecutor], translated)).toEqual([
		{ ...localExecutor, label: translated },
		remoteExecutor,
	]);
});
