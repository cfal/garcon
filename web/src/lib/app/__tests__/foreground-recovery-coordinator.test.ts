import { createModelCatalogStore } from '$lib/agents/model-catalog-store.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor } from '$lib/executors/__tests__/fixtures';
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

it('coalesces visible and pageshow until inventory settles', async () => {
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

it.each(['online', 'reconnect'] as const)('supersedes a hung inventory on %s', async trigger => {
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
