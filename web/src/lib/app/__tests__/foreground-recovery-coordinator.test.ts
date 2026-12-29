import { flushSync, untrack } from 'svelte';
import { toStore } from 'svelte/store';
import { createModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { nativeCatalogAgent } from '../../../test/model-catalog';
import { CATALOG_INSTANCE_HEADER } from '$shared/model-catalog';
import { expect, it, vi } from 'vitest';
import { ForegroundRecoveryCoordinator } from '../foreground-recovery-coordinator';

function fixture() {
	const inventory = Promise.withResolvers<void>();
	const dependencies = {
		executors: { refresh: vi.fn(() => inventory.promise) },
		modelCatalog: { markAllReconnectStale: vi.fn(), recoverActive: vi.fn(async () => {}) },
		apiProviders: { reconcileOnReconnect: vi.fn() },
		canRecover: vi.fn(() => true),
		activeExecutorIds: () => ['local', 'selected'],
	};
	return { ...dependencies, inventory, recovery: new ForegroundRecoveryCoordinator(dependencies) };
}

it('coalesces visible recovery until inventory settles', async () => {
	const { recovery, inventory, executors, modelCatalog } = fixture();
	recovery.visibilityChanged(true);
	recovery.visibilityChanged(false);
	const pending = recovery.recover();
	expect(recovery.recover()).toBe(pending);
	expect(executors.refresh).toHaveBeenCalledOnce();
	expect(modelCatalog.recoverActive).not.toHaveBeenCalled();
	inventory.resolve();
	await pending;
	expect(modelCatalog.recoverActive).toHaveBeenCalledExactlyOnceWith({
		activeExecutorIds: ['local', 'selected'], supersedeStartedBefore: expect.any(Number),
	});
});

it('joins boot demand on the initial connection and supersedes it only on a later reconnect', async () => {
	const clock = vi.spyOn(Date, 'now').mockReturnValue(100);
	try {
		const { recovery, inventory, executors, modelCatalog, apiProviders } = fixture();
		void executors.refresh();
		const initial = recovery.connect();
		expect(executors.refresh).toHaveBeenCalledTimes(2);
		expect(executors.refresh).toHaveBeenLastCalledWith({ supersedeStartedBefore: 0 });
		expect(apiProviders.reconcileOnReconnect).not.toHaveBeenCalled();
		expect(modelCatalog.markAllReconnectStale).not.toHaveBeenCalled();
		inventory.resolve();
		await initial;
		expect(modelCatalog.recoverActive).toHaveBeenCalledOnce();

		clock.mockReturnValue(200);
		executors.refresh.mockResolvedValue(undefined);
		await recovery.connect();
		expect(executors.refresh).toHaveBeenLastCalledWith({ supersedeStartedBefore: 200 });
		expect(apiProviders.reconcileOnReconnect).toHaveBeenCalledOnce();
		expect(modelCatalog.markAllReconnectStale).toHaveBeenCalledOnce();
		expect(modelCatalog.recoverActive).toHaveBeenCalledTimes(2);
	} finally { clock.mockRestore(); }
});

it('treats a later connect as a reconnect after an outage-driven first reconnect', async () => {
	const { recovery, inventory, executors, modelCatalog, apiProviders } = fixture();
	inventory.resolve();
	await recovery.reconnect();
	executors.refresh.mockResolvedValue(undefined);
	await recovery.connect();
	expect(apiProviders.reconcileOnReconnect).toHaveBeenCalledTimes(2);
	expect(modelCatalog.markAllReconnectStale).toHaveBeenCalledTimes(2);
});

it('joins cold in-flight Local and remote catalog requests on the initial connection', async () => {
	const inventory = [localExecutor, remoteExecutor];
	const executors = new ExecutorsStore(async () => inventory);
	const modelCatalog = createModelCatalogStore();
	const recoverActive = vi.spyOn(modelCatalog, 'recoverActive');
	const unsubscribe = executors.onChanged(() => modelCatalog.reconcileExecutors(executors.executors));
	const recovery = new ForegroundRecoveryCoordinator({
		...fixture(), executors, modelCatalog,
		activeExecutorIds: () => [localExecutor.id, remoteExecutor.id],
	});
	const responses = new Map<string, PromiseWithResolvers<Response>>();
	const signals: AbortSignal[] = [];
	const fetchCatalog = vi.fn((url: string, init?: RequestInit) => {
		const id = new URL(url, 'https://example.test').searchParams.get('executorId') ?? 'local';
		const pending = Promise.withResolvers<Response>();
		responses.set(id, pending);
		if (init?.signal) signals.push(init.signal);
		return pending.promise;
	});
	vi.stubGlobal('fetch', fetchCatalog);
	try {
		executors.applySnapshot(inventory);
		const local = modelCatalog.refreshIfStale();
		const remote = modelCatalog.forExecutor(remoteExecutor.id).refreshIfStale();
		const connected = recovery.connect();
		await vi.waitFor(() => expect(recoverActive).toHaveBeenCalled());
		expect(fetchCatalog).toHaveBeenCalledTimes(2);
		expect(signals.every(signal => !signal.aborted)).toBe(true);
		for (const executor of inventory) {
			responses.get(executor.id)?.resolve(Response.json({
				catalog: { agents: [nativeCatalogAgent('sample')], apiProviders: [] },
			}, { headers: { [CATALOG_INSTANCE_HEADER]: executor.instanceId, etag: executor.instanceId } }));
		}
		await Promise.all([local, remote, connected]);
		expect(fetchCatalog).toHaveBeenCalledTimes(2);
		expect(modelCatalog.isValidated).toBe(true);
		expect(modelCatalog.forExecutor(remoteExecutor.id).isValidated).toBe(true);
	} finally {
		recovery.dispose();
		unsubscribe();
		modelCatalog.dispose();
		executors.destroy();
		vi.unstubAllGlobals();
	}
});

it('runs registered transcript recovery on pageshow without adding socket recovery', async () => {
	const { recovery, inventory } = fixture();
	inventory.resolve();
	const recoverTranscript = vi.fn(async () => {});
	recovery.registerTranscriptRecovery(recoverTranscript);
	await recovery.pageshow();
	expect(recoverTranscript).toHaveBeenCalledOnce();
	await recovery.connect();
	expect(recoverTranscript).toHaveBeenCalledOnce();
	await recovery.reconnect();
	expect(recoverTranscript).toHaveBeenCalledOnce();
});

it('fires immediately on visibility and starts again after settlement', async () => {
	const first = Promise.withResolvers<void>();
	const { recovery, inventory } = fixture();
	const recoverTranscript = vi.fn()
		.mockImplementationOnce(() => first.promise)
		.mockResolvedValue(undefined);
	recovery.registerTranscriptRecovery(recoverTranscript);
	recovery.visibilityChanged(true);

	recovery.visibilityChanged(false);

	expect(recoverTranscript).toHaveBeenCalledOnce();
	first.resolve();
	await first.promise;
	await Promise.resolve();
	await Promise.resolve();
	const pending = recovery.recover();
	expect(recoverTranscript).toHaveBeenCalledTimes(2);
	inventory.resolve();
	await pending;
});

it('starts transcript recovery while inventory and catalog recovery are still pending', async () => {
	const catalog = Promise.withResolvers<void>();
	const { recovery, inventory, modelCatalog } = fixture();
	modelCatalog.recoverActive.mockReturnValue(catalog.promise);
	const recoverTranscript = vi.fn(async () => {});
	recovery.registerTranscriptRecovery(recoverTranscript);
	const pending = recovery.recover();

	expect(recoverTranscript).toHaveBeenCalledOnce();
	expect(modelCatalog.recoverActive).not.toHaveBeenCalled();
	inventory.resolve();
	await Promise.resolve();
	expect(modelCatalog.recoverActive).toHaveBeenCalledOnce();
	catalog.resolve();
	await pending;
});

it.each(['online-first', 'visible-first'] as const)('preserves transcript recovery across %s trigger ordering', async ordering => {
	const { recovery, inventory } = fixture();
	const recoverTranscript = vi.fn(async () => {});
	recovery.registerTranscriptRecovery(recoverTranscript);
	const requests = ordering === 'online-first'
		? [recovery.online(), recovery.recover()]
		: [recovery.recover(), recovery.online()];

	expect(recoverTranscript).toHaveBeenCalledOnce();
	inventory.resolve();
	await Promise.all(requests);
	expect(recoverTranscript).toHaveBeenCalledOnce();
});

it('defers hidden recovery and fences disposal', async () => {
	const { recovery, inventory, executors, modelCatalog, canRecover } = fixture();
	canRecover.mockReturnValue(false);
	await recovery.reconnect();
	expect(executors.refresh).not.toHaveBeenCalled();
	canRecover.mockReturnValue(true);
	const pending = recovery.recover();
	recovery.dispose();
	inventory.resolve();
	await pending;
	expect(modelCatalog.recoverActive).not.toHaveBeenCalled();
});

it.each(['online', 'pageshow', 'reconnect'] as const)('supersedes a hung inventory on %s', async trigger => {
	const clock = vi.spyOn(Date, 'now').mockReturnValue(100);
	try {
		const { recovery, inventory, executors, modelCatalog } = fixture();
		recovery.visibilityChanged(true);
		recovery.visibilityChanged(false);
		const stale = recovery.recover();
		clock.mockReturnValue(200);
		executors.refresh.mockResolvedValueOnce(undefined);
		await recovery[trigger]();
		expect(executors.refresh).toHaveBeenLastCalledWith({ supersedeStartedBefore: 200 });
		expect(modelCatalog.recoverActive).toHaveBeenCalledOnce();
		inventory.resolve();
		await stale;
		expect(modelCatalog.recoverActive).toHaveBeenCalledOnce();
	} finally { clock.mockRestore(); }
});

it('starts a new generation during catalog recovery even in the same millisecond', async () => {
	const clock = vi.spyOn(Date, 'now').mockReturnValue(100);
	try {
		const { recovery, inventory, executors, modelCatalog, apiProviders } = fixture();
		const stale = Promise.withResolvers<void>();
		modelCatalog.recoverActive.mockReturnValueOnce(stale.promise);
		inventory.resolve();
		const pending = recovery.recover();
		await Promise.resolve();
		expect(modelCatalog.recoverActive).toHaveBeenCalledOnce();
		await recovery.reconnect();
		expect(apiProviders.reconcileOnReconnect).toHaveBeenCalledOnce();
		expect(modelCatalog.markAllReconnectStale).toHaveBeenCalledOnce();
		expect(executors.refresh).toHaveBeenCalledTimes(2);
		expect(modelCatalog.recoverActive).toHaveBeenCalledTimes(2);
		stale.resolve();
		await pending;
	} finally { clock.mockRestore(); }
});

it('fences a late ordinary response until the real inventory publishes a replacement', async () => {
	const inventory = Promise.withResolvers<typeof localExecutor[]>();
	const executors = new ExecutorsStore(() => inventory.promise);
	const modelCatalog = createModelCatalogStore({
		onExecutorInstanceMismatch: () => executors.refresh({ force: true }),
	});
	const reconcile = executors.onChanged(() => modelCatalog.reconcileExecutors(executors.executors));
	const recovery = new ForegroundRecoveryCoordinator({ ...fixture(), executors, modelCatalog });
	const stale = Promise.withResolvers<Response>();
	const response = (instance: string) => Response.json({
		catalog: { agents: [nativeCatalogAgent('sample')], apiProviders: [] },
	}, { headers: { [CATALOG_INSTANCE_HEADER]: instance, etag: instance } });
	const fetchCatalog = vi.fn().mockReturnValueOnce(stale.promise).mockResolvedValueOnce(response('replacement'));
	vi.stubGlobal('fetch', fetchCatalog);
	try {
		executors.applySnapshot([localExecutor]);
		const old = modelCatalog.forceRefresh();
		const current = recovery.reconnect();
		stale.resolve(response(localExecutor.instanceId));
		await old;
		expect(modelCatalog.isStale()).toBe(true);
		expect(modelCatalog.etag).toBeNull();
		expect(fetchCatalog).toHaveBeenCalledOnce();
		inventory.resolve([{ ...localExecutor, instanceId: 'replacement' }]);
		await current;
		expect(fetchCatalog).toHaveBeenCalledTimes(2);
		expect(modelCatalog.isValidated).toBe(true);
		expect(modelCatalog.etag).toBe('replacement');
	} finally {
		vi.unstubAllGlobals();
		recovery.dispose();
		reconcile();
		modelCatalog.dispose();
		executors.destroy();
	}
});

const workflow = { ...remoteExecutor, label: 'remote-wf' };
const idle = {
	...remoteExecutor, id: '33333333-3333-4333-8333-333333333333', label: 'remote-idle', instanceId: 'idle',
};

const failedIdle = {
	...remoteExecutor, id: '44444444-4444-4444-8444-444444444444', label: 'remote-failed', instanceId: 'failed',
};

function remoteFixture(inventoryFails = false) {
	const inventory = [localExecutor, workflow, idle, failedIdle];
	const executors = new ExecutorsStore(async () => {
		if (inventoryFails) throw new TypeError('offline');
		return inventory;
	});
	const modelCatalog = createModelCatalogStore();
	const unsubscribe = executors.onChanged(() => modelCatalog.reconcileExecutors(executors.executors));
	executors.applySnapshot(inventory);
	const recovery = new ForegroundRecoveryCoordinator({
		...fixture(), executors, modelCatalog, activeExecutorIds: () => ['local'],
	});
	const remote = modelCatalog.forExecutor(workflow.id);
	const unused = modelCatalog.forExecutor(idle.id);
	const fetchCatalog = vi.fn(async (url: string) => {
		const id = new URL(url, 'https://example.test').searchParams.get('executorId') ?? 'local';
		const executor = inventory.find(entry => entry.id === id);
		if (!executor) throw new Error('Unknown executor');
		return Response.json({
			catalog: { agents: [nativeCatalogAgent('sample')], apiProviders: [] },
		}, { headers: { [CATALOG_INSTANCE_HEADER]: executor.instanceId, etag: 'fresh' } });
	});
	vi.stubGlobal('fetch', fetchCatalog);
	return {
		recovery, executors, remote, unused, fetchCatalog, failed: modelCatalog.forExecutor(failedIdle.id),
		dispose() {
			recovery.dispose();
			unsubscribe();
			modelCatalog.dispose();
			executors.destroy();
			vi.unstubAllGlobals();
		},
	};
}

it.each(['in flight', 'backoff', 'inventory failure'])('restarts only interrupted remote demand during %s', async scenario => {
	vi.useFakeTimers();
	const { recovery, executors, remote, unused, fetchCatalog, dispose } = remoteFixture(scenario === 'inventory failure');
	try {
		const old = Promise.withResolvers<Response>();
		if (scenario === 'backoff') fetchCatalog.mockRejectedValueOnce(new TypeError('offline'));
		else fetchCatalog.mockReturnValueOnce(old.promise);
		const pending = remote.refreshIfStale();
		if (scenario === 'backoff') {
			await pending;
			expect(remote.error).toBe('offline');
		}
		fetchCatalog.mockClear();
		await recovery.reconnect();
		if (scenario === 'inventory failure') expect(executors.error).toBe('offline');
		old.resolve(new Response(null, { status: 503 }));
		await pending;
		if (scenario === 'backoff') await vi.advanceTimersByTimeAsync(30_000);
		expect(remote.isValidated).toBe(true);
		expect(unused.isStale()).toBe(true);
		expect(fetchCatalog.mock.calls.map(([url]) => url)).toEqual([
			'/api/v1/models', `/api/v1/models?executorId=${workflow.id}`,
		]);
	} finally {
		dispose();
		vi.useRealTimers();
	}
});

it.each([200, 403])('notifies mounted workflow demand after %i without fetching healthy or errored idle catalogs', async status => {
	const { recovery, executors, remote, unused, failed, fetchCatalog, dispose } = remoteFixture();
	let unsubscribe: (() => void) | undefined;
	try {
		await unused.forceRefresh();
		fetchCatalog.mockResolvedValueOnce(new Response(null, { status: 403 }));
		await failed.forceRefresh();
		expect(failed.error).not.toBeNull();
		if (status === 403) fetchCatalog.mockResolvedValueOnce(new Response(null, { status }));
		await remote.forceRefresh();
		expect(remote.error !== null).toBe(status === 403);
		let demand = Promise.resolve();
		const version = toStore(() => executors.isReady(workflow.id) ? remote.version : null);
		unsubscribe = version.subscribe(value => {
			if (value !== null) demand = untrack(() => remote.refreshIfStale());
		});
		await demand;
		fetchCatalog.mockClear();
		await recovery.reconnect();
		flushSync();
		await demand;
		expect(remote.isStale()).toBe(false);
		expect(failed.error).not.toBeNull();
		expect(unused.isValidated).toBe(true);
		expect(unused.isStale()).toBe(true);
		expect(fetchCatalog.mock.calls.map(([url]) => url)).toEqual([
			'/api/v1/models', `/api/v1/models?executorId=${workflow.id}`,
		]);
	} finally {
		unsubscribe?.();
		dispose();
	}
});

it('replaces an in-flight non-chat read on visibility recovery without fetching idle remotes', async () => {
	vi.useFakeTimers();
	const { recovery, remote, unused, fetchCatalog, dispose } = remoteFixture();
	try {
		const old = Promise.withResolvers<Response>();
		fetchCatalog.mockReturnValueOnce(old.promise);
		const pending = remote.refreshIfStale();
		await vi.advanceTimersByTimeAsync(1);
		recovery.visibilityChanged(true);
		recovery.visibilityChanged(false);
		await recovery.recover();
		expect(remote.isValidated).toBe(true);
		old.resolve(new Response(null, { status: 403 }));
		await pending;
		expect(remote.error).toBeNull();
		expect(unused.isStale()).toBe(true);
		const url = `/api/v1/models?executorId=${workflow.id}`;
		expect(fetchCatalog.mock.calls.map(([path]) => path)).toEqual([url, '/api/v1/models', url]);
	} finally {
		dispose();
		vi.useRealTimers();
	}
});

it('does not restart discovery after disposal during mismatch reconciliation', async () => {
	const inventory = Promise.withResolvers<typeof localExecutor[]>();
	const started = Promise.withResolvers<void>();
	const executors = new ExecutorsStore(() => {
		started.resolve();
		return inventory.promise;
	});
	const catalog = createModelCatalogStore({
		onExecutorInstanceMismatch: () => executors.refresh({ force: true }),
	});
	const unsubscribe = executors.onChanged(() => catalog.reconcileExecutors(executors.executors));
	const replacement = { ...localExecutor, instanceId: 'replacement' };
	const fetchCatalog = vi.fn(async () => Response.json({
		catalog: { agents: [nativeCatalogAgent('sample')], apiProviders: [] },
	}, { headers: { [CATALOG_INSTANCE_HEADER]: replacement.instanceId } }));
	vi.stubGlobal('fetch', fetchCatalog);
	try {
		executors.applySnapshot([localExecutor]);
		const pending = catalog.forceRefresh();
		await started.promise;
		executors.applySnapshot([replacement]);
		catalog.dispose();
		const version = catalog.version;
		inventory.resolve([replacement]);
		await pending;
		expect(fetchCatalog).toHaveBeenCalledOnce();
		expect(catalog.version).toBe(version);
		expect(catalog.isValidated).toBe(false);
		expect(catalog.getAgent('sample')).toBeNull();
	} finally {
		unsubscribe();
		executors.destroy();
		vi.unstubAllGlobals();
	}
});
