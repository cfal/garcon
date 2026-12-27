import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import type { ProjectTarget } from '$shared/project-resolution';
import { ProjectResolutionStore } from '../project-resolution-store.svelte';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';

const CHAT_ID = '1783725900000800';
const target = {
	kind: 'chat',
	chatId: CHAT_ID,
	projectPath: '/workspace/project',
} as const;

describe('ProjectResolutionStore', () => {
	it('does not dispatch path inspection while the selected executor is offline', async () => {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor, { ...remoteExecutor, availability: 'offline' }]);
		const fetchResolution = vi.fn<typeof import('$lib/api/project-resolution').resolveProject>()
			.mockRejectedValue(new ApiError(503, 'Offline', 'EXECUTOR_UNAVAILABLE'));
		const store = new ProjectResolutionStore(fetchResolution, undefined, executors);
		const lease = store.retain({ ...target, executorId: remoteExecutor.id });
		await lease.resolve();
		expect(fetchResolution).not.toHaveBeenCalled();
		expect(lease.snapshot.kind).toBe('request-failed');
		executors.applySnapshot([localExecutor, remoteExecutor]);
		fetchResolution.mockResolvedValue({ target, resolution: { kind: 'available', effectiveProjectKey: '/worker/project' } });
		await lease.resolve();
		expect(fetchResolution).not.toHaveBeenCalled();
		const ready = store.retain({ ...target, executorId: remoteExecutor.id });
		await ready.resolve();
		expect(fetchResolution).toHaveBeenCalledTimes(1);
		expect(ready.snapshot.kind).toBe('available');
		ready.release();
		lease.release();
		store.destroy();
	});

	it('fences retained and pending resolutions when only the accepted executor instance changes', async () => {
		const executors = new ExecutorsStore();
		executors.applySnapshot([localExecutor, remoteExecutor]);
		const pending = Promise.withResolvers<Awaited<ReturnType<typeof import('$lib/api/project-resolution').resolveProject>>>();
		const fetchResolution = vi.fn<typeof import('$lib/api/project-resolution').resolveProject>()
			.mockResolvedValueOnce({ target, resolution: { kind: 'available', effectiveProjectKey: '/local' } })
			.mockReturnValueOnce(pending.promise)
			.mockResolvedValueOnce({ target, resolution: { kind: 'unavailable', reason: 'outside-base' } });
		const store = new ProjectResolutionStore(fetchResolution, undefined, executors);
		const remoteTarget = { ...target, executorId: remoteExecutor.id };
		const local = store.retain(target);
		await local.resolve();
		const old = store.retain(remoteTarget);
		const loading = old.resolve();
		const localKey = store.lifecycleKey(target);
		const oldKey = store.lifecycleKey(remoteTarget);
		executors.applySnapshot([localExecutor, { ...remoteExecutor, instanceId: 'replacement' }]);
		expect(store.lifecycleKey(remoteTarget)).not.toBe(oldKey);
		expect(store.lifecycleKey(target)).toBe(localKey);
		expect(store.snapshotFor(remoteTarget).kind).toBe('unchecked');
		expect(old.snapshot.kind).toBe('unchecked');
		const replacement = store.retain(remoteTarget);
		await replacement.resolve();
		pending.resolve({ target: remoteTarget, resolution: { kind: 'available', effectiveProjectKey: '/stale' } });
		await loading;
		expect(store.snapshotFor(remoteTarget)).toEqual({ kind: 'unavailable', reason: 'outside-base' });
		expect(store.snapshotFor(target)).toEqual({ kind: 'available', effectiveProjectKey: '/local' });
		old.release(); replacement.release(); local.release(); store.destroy();
	});

	it('retains observations without fetching until an owner requests resolution', () => {
		const fetchResolution = vi.fn();
		const store = new ProjectResolutionStore(fetchResolution);
		const lease = store.retain(target);

		expect(fetchResolution).not.toHaveBeenCalled();
		expect(lease.snapshot).toEqual({ kind: 'unchecked' });

		lease.release();
	});

	it('coalesces retained demand and prunes after the final release', async () => {
		const result = Promise.withResolvers<{
			target: typeof target;
			resolution: { kind: 'available'; effectiveProjectKey: string };
		}>();
		const fetchResolution = vi.fn(() => result.promise);
		const store = new ProjectResolutionStore(fetchResolution);
		const first = store.retain(target);
		const second = store.retain(target);

		const firstResolve = first.resolve();
		const secondResolve = second.resolve();
		expect(fetchResolution).toHaveBeenCalledTimes(1);
		expect(first.snapshot).toEqual({ kind: 'resolving' });
		result.resolve({
			target,
			resolution: { kind: 'available', effectiveProjectKey: '/real/project' },
		});
		await Promise.all([firstResolve, secondResolve]);
		expect(second.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/project',
		});

		first.release();
		expect(store.snapshotFor(target).kind).toBe('available');
		second.release();
		expect(store.snapshotFor(target)).toEqual({ kind: 'unchecked' });
	});

	it('fences a released record from a later lease for the same target', async () => {
		const stale = Promise.withResolvers<{
			target: typeof target;
			resolution: { kind: 'available'; effectiveProjectKey: string };
		}>();
		const fetchResolution = vi
			.fn()
			.mockReturnValueOnce(stale.promise)
			.mockResolvedValueOnce({
				target,
				resolution: { kind: 'available' as const, effectiveProjectKey: '/real/current' },
			});
		const store = new ProjectResolutionStore(fetchResolution);
		const first = store.retain(target);
		const firstResolution = first.resolve();
		first.release();
		const replacement = store.retain(target);

		stale.resolve({
			target,
			resolution: { kind: 'available', effectiveProjectKey: '/real/stale' },
		});
		await firstResolution;

		expect(first.snapshot).toEqual({ kind: 'unchecked' });
		expect(replacement.snapshot).toEqual({ kind: 'unchecked' });
		await replacement.resolve();
		expect(fetchResolution).toHaveBeenCalledTimes(2);
		expect(replacement.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/current',
		});
		replacement.release();
	});

	it('preserves an available observation while a fresh resolution is pending', async () => {
		const refresh = Promise.withResolvers<{
			target: typeof target;
			resolution: { kind: 'available'; effectiveProjectKey: string };
		}>();
		const fetchResolution = vi
			.fn()
			.mockResolvedValueOnce({
				target,
				resolution: { kind: 'available' as const, effectiveProjectKey: '/real/project' },
			})
			.mockReturnValueOnce(refresh.promise);
		const store = new ProjectResolutionStore(fetchResolution);
		const lease = store.retain(target);
		await lease.resolve();

		const pending = lease.resolve();

		expect(lease.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/project',
		});
		refresh.resolve({
			target,
			resolution: { kind: 'available', effectiveProjectKey: '/real/project-refreshed' },
		});
		await pending;
		expect(lease.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/project-refreshed',
		});
		lease.release();
	});

	it('aborts and ignores a late result after the target becomes obsolete', async () => {
		const result = Promise.withResolvers<{
			target: typeof target;
			resolution: { kind: 'available'; effectiveProjectKey: string };
		}>();
		let capturedSignal: AbortSignal | undefined;
		const store = new ProjectResolutionStore((_target, signal) => {
			capturedSignal = signal;
			return result.promise;
		});
		const lease = store.retain(target);
		const pending = lease.resolve();
		store.markObsoleteChatTargets(CHAT_ID, '/workspace/replacement');

		expect(capturedSignal?.aborted).toBe(true);
		result.resolve({
			target,
			resolution: { kind: 'available', effectiveProjectKey: '/stale/project' },
		});
		await pending;
		expect(lease.snapshot).toEqual({ kind: 'unchecked' });
		lease.release();
	});

	it('preserves a matching destination while a relocation echo is pending', async () => {
		const destination = { ...target, projectPath: '/workspace/replacement' } as const;
		const result = Promise.withResolvers<{
			target: typeof destination;
			resolution: { kind: 'available'; effectiveProjectKey: string };
		}>();
		let capturedSignal: AbortSignal | undefined;
		const store = new ProjectResolutionStore((_target, signal) => {
			capturedSignal = signal;
			return result.promise;
		});
		const lease = store.retain(destination);
		const pending = lease.resolve();

		store.markObsoleteChatTargets(CHAT_ID, destination.projectPath);

		expect(capturedSignal?.aborted).toBe(false);
		expect(lease.snapshot).toEqual({ kind: 'resolving' });
		result.resolve({
			target: destination,
			resolution: { kind: 'available', effectiveProjectKey: '/real/replacement' },
		});
		await pending;
		expect(lease.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/replacement',
		});
		lease.release();
	});

	it('preserves a resolved destination across duplicate relocation notifications', async () => {
		const destination = { ...target, projectPath: '/workspace/replacement' } as const;
		const fetchResolution = vi.fn(async (requested: ProjectTarget) => ({
			target: requested,
			resolution: {
				kind: 'available' as const,
				effectiveProjectKey: `/real${requested.projectPath}`,
			},
		}));
		const store = new ProjectResolutionStore(fetchResolution);
		const oldLease = store.retain(target);
		const lease = store.retain(destination);
		await Promise.all([oldLease.resolve(), lease.resolve()]);

		store.markObsoleteChatTargets(CHAT_ID, destination.projectPath);
		store.markObsoleteChatTargets(CHAT_ID, destination.projectPath);

		expect(fetchResolution).toHaveBeenCalledTimes(2);
		expect(oldLease.snapshot).toEqual({ kind: 'unchecked' });
		expect(lease.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/workspace/replacement',
		});
		oldLease.release();
		lease.release();
	});

	it('keeps the current destination resolved when an old binding reports a change', async () => {
		const destination = { ...target, projectPath: '/workspace/replacement' } as const;
		const oldResult = Promise.withResolvers<never>();
		const onBindingChanged = vi.fn();
		const store = new ProjectResolutionStore(async (requested) => {
			if (requested.projectPath === target.projectPath) return oldResult.promise;
			return {
				target: requested,
				resolution: {
					kind: 'available',
					effectiveProjectKey: '/real/replacement',
				} as const,
			};
		}, onBindingChanged);
		const oldLease = store.retain(target);
		const destinationLease = store.retain(destination);
		const oldPending = oldLease.resolve();
		await destinationLease.resolve();

		oldResult.reject(new ApiError(409, 'changed', 'PROJECT_PATH_CHANGED'));
		await oldPending;

		expect(oldLease.snapshot).toEqual({ kind: 'request-failed', message: 'changed' });
		expect(destinationLease.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/replacement',
		});
		expect(onBindingChanged).toHaveBeenCalledWith(target);
		oldLease.release();
		destinationLease.release();
	});

	it('supersedes a pending request when Retry starts a fresh inspection', async () => {
		const first = Promise.withResolvers<{
			target: typeof target;
			resolution: { kind: 'available'; effectiveProjectKey: string };
		}>();
		const second = Promise.withResolvers<{
			target: typeof target;
			resolution: { kind: 'unavailable'; reason: 'not-found' };
		}>();
		const signals: AbortSignal[] = [];
		const fetchResolution = vi.fn((_target, signal: AbortSignal) => {
			signals.push(signal);
			return signals.length === 1 ? first.promise : second.promise;
		});
		const store = new ProjectResolutionStore(fetchResolution);
		const lease = store.retain(target);
		const original = lease.resolve();
		const retry = lease.retry();

		expect(signals[0]?.aborted).toBe(true);
		expect(signals[1]?.aborted).toBe(false);
		first.resolve({
			target,
			resolution: { kind: 'available', effectiveProjectKey: '/stale/project' },
		});
		await Promise.resolve();
		expect(lease.snapshot).toEqual({ kind: 'resolving' });
		second.resolve({ target, resolution: { kind: 'unavailable', reason: 'not-found' } });
		await Promise.all([original, retry]);
		expect(lease.snapshot).toEqual({ kind: 'unavailable', reason: 'not-found' });
		lease.release();
	});

	it('ignores an obsolete binding rejection after same-target retry', async () => {
		const first = Promise.withResolvers<never>();
		const second = Promise.withResolvers<{
			target: typeof target;
			resolution: { kind: 'available'; effectiveProjectKey: string };
		}>();
		const onBindingChanged = vi.fn();
		const fetchResolution = vi
			.fn()
			.mockReturnValueOnce(first.promise)
			.mockReturnValueOnce(second.promise);
		const store = new ProjectResolutionStore(fetchResolution, onBindingChanged);
		const lease = store.retain(target);
		const original = lease.resolve();
		const retry = lease.retry();

		first.reject(new ApiError(409, 'obsolete', 'PROJECT_PATH_CHANGED'));
		second.resolve({
			target,
			resolution: { kind: 'available', effectiveProjectKey: '/real/current' },
		});
		await Promise.all([original, retry]);

		expect(lease.snapshot).toEqual({
			kind: 'available',
			effectiveProjectKey: '/real/current',
		});
		expect(onBindingChanged).not.toHaveBeenCalled();
		lease.release();
	});

	it('retires the prior incarnation across repeated A/B/A binding changes', async () => {
		const targetB = { ...target, projectPath: '/workspace/project-b' } as const;
		const fetchResolution = vi.fn(async (requested: ProjectTarget) => ({
			target: requested,
			resolution: {
				kind: 'available' as const,
				effectiveProjectKey: `/real${requested.projectPath}`,
			},
		}));
		const store = new ProjectResolutionStore(fetchResolution);

		const firstLifecycleKey = store.lifecycleKey(target);
		const firstA = store.retain(target);
		await firstA.resolve();
		store.markObsoleteChatTargets(CHAT_ID, targetB.projectPath);
		store.markObsoleteChatTargets(CHAT_ID, target.projectPath);
		const secondLifecycleKey = store.lifecycleKey(target);
		const secondA = store.retain(target);

		expect(secondA.snapshot).toEqual({ kind: 'unchecked' });
		expect(secondLifecycleKey).not.toBe(firstLifecycleKey);
		expect(firstA.snapshot).toEqual({ kind: 'unchecked' });
		await secondA.resolve();
		expect(fetchResolution).toHaveBeenCalledTimes(2);
		firstA.release();
		secondA.release();
	});

	it('removes retained targets and resets the chat lifecycle revision', async () => {
		const fetchResolution = vi.fn(async (requested: ProjectTarget) => ({
			target: requested,
			resolution: { kind: 'available' as const, effectiveProjectKey: '/real/project' },
		}));
		const store = new ProjectResolutionStore(fetchResolution);
		const initialLifecycleKey = store.lifecycleKey(target);
		store.markObsoleteChatTargets(CHAT_ID, target.projectPath);
		const boundLifecycleKey = store.lifecycleKey(target);
		const lease = store.retain(target);
		await lease.resolve();

		store.removeChatTargets(CHAT_ID);

		expect(boundLifecycleKey).not.toBe(initialLifecycleKey);
		expect(store.lifecycleKey(target)).toBe(initialLifecycleKey);
		expect(lease.snapshot).toEqual({ kind: 'unchecked' });
		expect(store.snapshotFor(target)).toEqual({ kind: 'unchecked' });
		const replacement = store.retain(target);
		expect(replacement.snapshot).toEqual({ kind: 'unchecked' });
		lease.release();
		replacement.release();
	});

	it('does not let released leases start or supersede requests', async () => {
		const fetchResolution = vi.fn(async (requested: ProjectTarget) => ({
			target: requested,
			resolution: { kind: 'available' as const, effectiveProjectKey: '/real/project' },
		}));
		const store = new ProjectResolutionStore(fetchResolution);
		const lease = store.retain(target);
		lease.release();

		await expect(lease.resolve()).rejects.toThrow('Project resolution lease has been released');
		await expect(lease.retry()).rejects.toThrow('Project resolution lease has been released');
		expect(fetchResolution).not.toHaveBeenCalled();
	});

	it('aborts every retained request when the owning workspace is destroyed', async () => {
		const signals: AbortSignal[] = [];
		const fetchResolution = vi.fn((_target, signal: AbortSignal) => {
			signals.push(signal);
			return new Promise<never>(() => undefined);
		});
		const store = new ProjectResolutionStore(fetchResolution);
		const first = store.retain(target);
		const second = store.retain({ ...target, projectPath: '/workspace/project-b' });
		void first.resolve();
		void second.resolve();

		store.destroy();

		expect(signals).toHaveLength(2);
		expect(signals.every((signal) => signal.aborted)).toBe(true);
		expect(store.snapshotFor(target)).toEqual({ kind: 'unchecked' });
		await expect(first.resolve()).resolves.toBeUndefined();
		expect(() => store.retain(target)).toThrow('Project resolution store has been destroyed');
	});

	it('invalidates chat metadata when the server reports a changed binding', async () => {
		const onBindingChanged = vi.fn();
		const store = new ProjectResolutionStore(async () => {
			throw new ApiError(409, 'changed', 'PROJECT_PATH_CHANGED');
		}, onBindingChanged);
		const lease = store.retain(target);

		await lease.resolve();

		expect(lease.snapshot).toEqual({ kind: 'request-failed', message: 'changed' });
		expect(onBindingChanged).toHaveBeenCalledWith(target);
		lease.release();
	});
});

it('formats project request timeouts', async () => {
	const store = new ProjectResolutionStore(vi.fn().mockRejectedValue(new DOMException('raw', 'TimeoutError')));
	const lease = store.retain(target);
	await lease.resolve();
	expect(lease.snapshot).toEqual({ kind: 'request-failed', message: 'The request timed out. Please try again.' });
	lease.release();
	store.destroy();
});
