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

it('coalesces overlapping recovery until inventory settles', async () => {
	const { recovery, inventory, executors, modelCatalog, apiProviders } = fixture();
	recovery.visibilityChanged(true);
	recovery.visibilityChanged(false);
	const pending = recovery.recover();
	recovery.reconnect();
	expect(recovery.recover()).toBe(pending);
	expect(apiProviders.reconcileOnReconnect).toHaveBeenCalledOnce();
	expect(modelCatalog.markAllReconnectStale).toHaveBeenCalledOnce();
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
	recovery.reconnect();
	expect(executors.refresh).not.toHaveBeenCalled();
	canRecover.mockReturnValue(true);
	const pending = recovery.recover();
	recovery.dispose();
	inventory.resolve();
	await pending;
	expect(modelCatalog.recoverActive).not.toHaveBeenCalled();
});
