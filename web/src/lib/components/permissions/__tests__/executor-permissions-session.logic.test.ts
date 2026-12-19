import { expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import type { ExecutorSnapshot } from '$shared/executors';
import {
	CLI_PERMISSION_KEYS,
	type CliPermissions,
	type ExecutorScriptPolicySnapshot,
	type SetExecutorScriptPermissionsRequest,
} from '$shared/script-permissions';
import {
	ExecutorPermissionsSession,
	normalizeCliPermissions,
	type ExecutorPermissionsAuth,
	type ExecutorPermissionsTransport,
} from '../executor-permissions-session.svelte';

function remoteId(index: number): string {
	return `00000000-0000-4000-8000-${String(index).padStart(12, '0')}`;
}

const localExecutor = {
	id: 'local',
	label: 'Local',
	kind: 'local',
	enabled: true,
	direction: null,
	allowControllerCli: true,
	allowExecutorManagement: true,
	availability: 'ready',
	projectBasePath: '/workspace',
	instanceId: 'local-instance',
	bulk: null,
	lastError: null,
	executorServices: {
		files: true,
		git: true,
		gh: true,
		terminals: true,
		directoryCreation: true,
		browser: false,
		scriptEvaluation: true,
	},
} satisfies ExecutorSnapshot;

function remoteExecutor(
	id: string,
	overrides: Partial<ExecutorSnapshot> = {},
): ExecutorSnapshot {
	return {
		id,
		label: `Synthetic ${id.slice(-1)}`,
		kind: 'remote',
		enabled: true,
		direction: 'executor-connects',
		allowControllerCli: false,
		allowExecutorManagement: false,
		availability: 'ready',
		projectBasePath: '/worker',
		instanceId: 'instance-one',
		bulk: { availability: 'ready', lastError: null },
		lastError: null,
		executorServices: {
			files: false,
			git: false,
			gh: false,
			terminals: false,
			directoryCreation: false,
			browser: false,
			scriptEvaluation: false,
		},
		...overrides,
	};
}

function effectiveCli(
	allowsManagement = false,
): ExecutorScriptPolicySnapshot['effectiveCliPermissions'] {
	return {
		allowsManagement,
		scope: 'this-executor',
		rules: Object.fromEntries(
			CLI_PERMISSION_KEYS.map((key) => [key, 'deny']),
		) as ExecutorScriptPolicySnapshot['effectiveCliPermissions']['rules'],
	};
}

function policy(
	executorId: string,
	revision: string,
	overrides: Partial<ExecutorScriptPolicySnapshot> = {},
): ExecutorScriptPolicySnapshot {
	return {
		executorId,
		scriptLimits: { allowWorkspaceReads: false },
		cliPermissions: { mode: 'off' },
		effectiveCliPermissions: effectiveCli(),
		allowExecutorManagement: false,
		policyRevision: revision,
		...overrides,
	};
}

function testAuth(initialToken: string | null = 'token-a') {
	const state = { token: initialToken, canDispatch: true };
	return {
		state,
		auth: {
			token: () => state.token,
			canDispatch: () => state.canDispatch,
		} satisfies ExecutorPermissionsAuth,
	};
}

async function settle(): Promise<void> {
	for (let index = 0; index < 12; index += 1) await Promise.resolve();
}

function sessionFor(
	executors: ExecutorSnapshot[],
	read: ExecutorPermissionsTransport['read'],
	write: ExecutorPermissionsTransport['write'] = vi.fn(),
	auth = testAuth(),
): { session: ExecutorPermissionsSession; executors: ExecutorsStore; auth: ReturnType<typeof testAuth> } {
	const store = new ExecutorsStore();
	store.applySnapshot(executors);
	const session = new ExecutorPermissionsSession({
		executors: store,
		transport: { read, write },
		auth: auth.auth,
	});
	return { session, executors: store, auth };
}

it('loads every remote including disconnected and disabled executors without fetching Local', async () => {
	const first = remoteId(1);
	const second = remoteId(2);
	const read = vi.fn(async (executorId: string) => policy(executorId, `rev-${executorId.slice(-1)}`));
	const write = vi.fn();
	const { session, executors } = sessionFor(
		[
			localExecutor,
			remoteExecutor(first, {
				availability: 'offline',
				instanceId: null,
				bulk: { availability: 'offline', lastError: null },
			}),
			remoteExecutor(second, {
				enabled: false,
				availability: 'offline',
				instanceId: null,
				bulk: { availability: 'offline', lastError: null },
			}),
		],
		read,
		write,
	);
	expect(session.rows.map((row) => row.executorId)).toEqual([first, second]);
	expect(session.rows.map((row) => row.status)).toEqual(['loading', 'loading']);
	expect(session.rows.every((row) => row.loading)).toBe(true);
	await settle();
	expect(read.mock.calls.map(([executorId]) => executorId)).toEqual([first, second]);
	expect(read.mock.calls.some(([executorId]) => executorId === 'local')).toBe(false);
	const firstRow = session.row(first);
	expect(firstRow?.ready).toBe(false);
	expect(firstRow?.status).toBe('ready');
	expect(firstRow?.snapshot?.policyRevision).toBe('rev-1');
	expect(firstRow?.loading).toBe(false);
	expect(firstRow?.canSave).toBe(true);
	expect(session.row(second)?.ready).toBe(false);
	expect(session.row(second)?.snapshot?.policyRevision).toBe('rev-2');
	expect(session.row('local')).toBeUndefined();
	expect(await session.save('local', { allowExecutorManagement: true })).toEqual({
		kind: 'blocked',
		reason: 'unavailable',
	});
	await session.reload('local');
	expect(write).not.toHaveBeenCalled();
	expect(read).toHaveBeenCalledTimes(2);

	executors.applySnapshot([
		localExecutor,
		remoteExecutor(first),
		remoteExecutor(second, {
			enabled: false,
			availability: 'offline',
			instanceId: null,
			bulk: { availability: 'offline', lastError: null },
		}),
	]);
	await settle();
	expect(read).toHaveBeenCalledTimes(2);
	expect(session.row(first)?.ready).toBe(true);
	expect(session.row(second)?.ready).toBe(false);
	session.dispose();
});

it('bounds remote reads to four in flight even across replacement and deletion churn', async () => {
	const ids = Array.from({ length: 8 }, (_, index) => remoteId(index + 1));
	const calls: Array<{
		executorId: string;
		signal: AbortSignal;
		resolve: (value: ExecutorScriptPolicySnapshot) => void;
	}> = [];
	let active = 0;
	let maxActive = 0;
	const read = vi.fn((executorId: string, signal: AbortSignal) => {
		active += 1;
		maxActive = Math.max(maxActive, active);
		const deferred = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
		calls.push({ executorId, signal, resolve: deferred.resolve });
		signal.addEventListener('abort', () => deferred.reject(new Error('aborted')));
		return deferred.promise.finally(() => {
			active -= 1;
		});
	});
	const { session, executors } = sessionFor(
		[localExecutor, ...ids.map((id) => remoteExecutor(id))],
		read,
	);
	expect(calls.map((call) => call.executorId)).toEqual(ids.slice(0, 4));
	expect(maxActive).toBe(4);

	executors.applySnapshot([
		localExecutor,
		remoteExecutor(ids[0], { instanceId: 'instance-two' }),
		remoteExecutor(ids[1]),
		remoteExecutor(ids[2]),
		remoteExecutor(ids[3]),
		remoteExecutor(remoteId(9)),
	]);
	await settle();
	expect(calls.some((call) => call.executorId === ids[5])).toBe(false);
	expect(calls.some((call) => call.executorId === ids[6])).toBe(false);
	expect(calls.some((call) => call.executorId === ids[7])).toBe(false);
	expect(calls.find((call) => call.executorId === ids[0])?.signal.aborted).toBe(true);
	expect(maxActive).toBeLessThanOrEqual(4);
	expect(active).toBeLessThanOrEqual(4);

	for (let round = 0; round < 4; round += 1) {
		for (const call of calls) call.resolve(policy(call.executorId, `rev-${call.executorId}`));
		await settle();
	}
	expect(maxActive).toBeLessThanOrEqual(4);
	expect(active).toBe(0);
	expect(session.rows.every((row) => row.status === 'ready')).toBe(true);
	expect(session.rows.map((row) => row.executorId)).toEqual([
		ids[0],
		ids[1],
		ids[2],
		ids[3],
		remoteId(9),
	]);
	session.dispose();
});

it('normalizes CLI permissions and patches only changed fields onto the exact base', async () => {
	expect(normalizeCliPermissions({ mode: 'off' })).toEqual({ mode: 'off' });
	expect(
		normalizeCliPermissions({
			mode: 'full',
			rules: { transcripts: 'allow' },
			scope: 'all-executors',
		} as unknown as CliPermissions),
	).toEqual({ mode: 'full' });
	expect(
		normalizeCliPermissions({
			mode: 'global',
			scope: 'all-executors',
		} as unknown as CliPermissions),
	).toEqual({ mode: 'global' });
	expect(
		normalizeCliPermissions({
			mode: 'custom',
			rules: { transcripts: 'allow' },
			scope: 'all-executors',
		}),
	).toEqual({
		mode: 'custom',
		rules: { transcripts: 'allow' },
		scope: 'all-executors',
	});

	const id = remoteId(1);
	const base = policy(id, 'rev-1', {
		scriptLimits: { allowWorkspaceReads: false },
		cliPermissions: { mode: 'global' },
		allowExecutorManagement: true,
	});
	const write = vi.fn(async (_id: string, request: SetExecutorScriptPermissionsRequest) =>
		policy(id, 'rev-2', {
			scriptLimits: request.scriptLimits,
			cliPermissions: request.cliPermissions,
			allowExecutorManagement: request.allowExecutorManagement,
		}),
	);
	const read = vi.fn(async () => base);
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read, write);
	await settle();
	const result = await session.save(id, {
		cliPermissions: { mode: 'custom', scope: 'all-executors', rules: { transcripts: 'allow' } },
	});
	expect(write).toHaveBeenCalledExactlyOnceWith(
		id,
		{
			policyRevision: 'rev-1',
			scriptLimits: { allowWorkspaceReads: false },
			cliPermissions: { mode: 'custom', scope: 'all-executors', rules: { transcripts: 'allow' } },
			allowExecutorManagement: true,
		},
		expect.any(AbortSignal),
	);
	expect(result.kind).toBe('saved');
	expect(session.row(id)?.snapshot?.policyRevision).toBe('rev-2');
	expect(session.row(id)?.saving).toBe(false);

	await session.save(id, {
		scriptLimits: { allowWorkspaceReads: true },
		allowExecutorManagement: false,
	});
	expect(write).toHaveBeenLastCalledWith(
		id,
		{
			policyRevision: 'rev-2',
			scriptLimits: { allowWorkspaceReads: true },
			cliPermissions: { mode: 'custom', scope: 'all-executors', rules: { transcripts: 'allow' } },
			allowExecutorManagement: false,
		},
		expect.any(AbortSignal),
	);
	session.dispose();
});

it('refreshes once on conflict, preserves the exact base, and blocks saving until reviewed', async () => {
	const id = remoteId(1);
	const base = policy(id, 'rev-1');
	const refreshed = policy(id, 'rev-2', { cliPermissions: { mode: 'full' } });
	const read = vi
		.fn<ExecutorPermissionsTransport['read']>()
		.mockResolvedValueOnce(base)
		.mockResolvedValueOnce(refreshed);
	const write = vi
		.fn<ExecutorPermissionsTransport['write']>()
		.mockRejectedValueOnce(new ApiError(409, 'Executor script policy changed', 'SCRIPT_POLICY_CHANGED'));
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read, write);
	await settle();
	const result = await session.save(id, { allowExecutorManagement: true });
	expect(write).toHaveBeenCalledOnce();
	expect(read).toHaveBeenCalledTimes(2);
	expect(result).toEqual({ kind: 'conflict', base, current: refreshed, error: null });
	expect(session.row(id)?.snapshot).toBe(refreshed);
	expect(session.row(id)?.conflict).toEqual({ base, current: refreshed });
	expect(session.row(id)?.canSave).toBe(false);
	expect(session.row(id)?.status).toBe('ready');
	expect(session.row(id)?.saving).toBe(false);
	expect(await session.save(id, { allowExecutorManagement: false })).toEqual({
		kind: 'blocked',
		reason: 'review-required',
	});
	expect(write).toHaveBeenCalledOnce();
	expect(session.acceptReview(id)).toBe(true);
	expect(session.row(id)?.conflict).toBeNull();
	expect(session.row(id)?.canSave).toBe(true);
	await session.save(id, { allowExecutorManagement: false });
	expect(write).toHaveBeenCalledTimes(2);
	expect(vi.mocked(write).mock.calls[1][1].policyRevision).toBe('rev-2');
	session.dispose();
});

it('keeps conflict review required when the single refresh fails until an explicit reload', async () => {
	const id = remoteId(1);
	const base = policy(id, 'rev-1');
	const reloaded = policy(id, 'rev-3');
	const read = vi
		.fn<ExecutorPermissionsTransport['read']>()
		.mockResolvedValueOnce(base)
		.mockRejectedValueOnce(new Error('Refresh failed'))
		.mockResolvedValueOnce(reloaded);
	const write = vi
		.fn<ExecutorPermissionsTransport['write']>()
		.mockRejectedValueOnce(new ApiError(409, 'Executor script policy changed', 'SCRIPT_POLICY_CHANGED'));
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read, write);
	await settle();
	const result = await session.save(id, { allowExecutorManagement: true });
	expect(result).toEqual({
		kind: 'conflict',
		base,
		current: null,
		error: 'Refresh failed',
	});
	expect(read).toHaveBeenCalledTimes(2);
	expect(session.row(id)?.conflict).toEqual({ base, current: null });
	expect(session.row(id)?.status).toBe('unavailable');
	expect(session.row(id)?.loadError).toBe('Refresh failed');
	expect(session.acceptReview(id)).toBe(false);
	expect(await session.save(id, { allowExecutorManagement: false })).toEqual({
		kind: 'blocked',
		reason: 'review-required',
	});
	expect(write).toHaveBeenCalledOnce();
	await session.reload(id);
	expect(read).toHaveBeenCalledTimes(3);
	expect(session.row(id)?.conflict).toEqual({ base, current: reloaded });
	expect(session.row(id)?.snapshot).toBe(reloaded);
	expect(session.row(id)?.canSave).toBe(false);
	expect(session.acceptReview(id)).toBe(true);
	expect(session.row(id)?.canSave).toBe(true);
	session.dispose();
});

it('never refreshes or replays an uncertain write and requires explicit reload recovery', async () => {
	const id = remoteId(1);
	const base = policy(id, 'rev-1');
	const reloaded = policy(id, 'rev-2');
	const read = vi
		.fn<ExecutorPermissionsTransport['read']>()
		.mockResolvedValueOnce(base)
		.mockResolvedValueOnce(reloaded);
	const write = vi
		.fn<ExecutorPermissionsTransport['write']>()
		.mockRejectedValueOnce(new TypeError('network down'));
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read, write);
	await settle();
	const result = await session.save(id, { allowExecutorManagement: true });
	expect(result).toEqual({ kind: 'uncertain', error: 'network down' });
	expect(read).toHaveBeenCalledOnce();
	expect(write).toHaveBeenCalledOnce();
	expect(session.row(id)?.snapshot).toBe(base);
	expect(session.row(id)?.uncertain).toBe(true);
	expect(session.row(id)?.saveError).toBe('network down');
	expect(session.row(id)?.canSave).toBe(false);
	expect(await session.save(id, { allowExecutorManagement: false })).toEqual({
		kind: 'blocked',
		reason: 'review-required',
	});
	expect(write).toHaveBeenCalledOnce();
	await session.reload(id);
	expect(read).toHaveBeenCalledTimes(2);
	expect(session.row(id)?.uncertain).toBe(false);
	expect(session.row(id)?.conflict).toEqual({ base, current: reloaded });
	expect(session.row(id)?.canSave).toBe(false);
	expect(session.acceptReview(id)).toBe(true);
	expect(session.row(id)?.canSave).toBe(true);
	session.dispose();
});

it('treats coded 5xx and unknown errors as uncertain but 4xx rejections as definite', async () => {
	const id = remoteId(1);
	const base = policy(id, 'rev-1');
	const read = vi.fn(async () => base);
	const write = vi
		.fn<ExecutorPermissionsTransport['write']>()
		.mockRejectedValueOnce(
			new ApiError(503, 'Script policy is unavailable', 'SCRIPT_POLICY_UNAVAILABLE', undefined, true),
		)
		.mockRejectedValueOnce(new ApiError(400, 'Invalid script policy', 'VALIDATION_FAILED'))
		.mockRejectedValueOnce(new ApiError(404, 'Executor not found', 'EXECUTOR_NOT_FOUND'));
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read, write);
	await settle();
	const unavailable = await session.save(id, { allowExecutorManagement: true });
	expect(unavailable).toEqual({ kind: 'uncertain', error: 'Script policy is unavailable' });
	expect(session.row(id)?.uncertain).toBe(true);
	expect(read).toHaveBeenCalledOnce();
	await session.reload(id);
	expect(session.row(id)?.uncertain).toBe(false);
	expect(session.row(id)?.conflict).toBeNull();
	expect(session.row(id)?.canSave).toBe(true);

	const rejected = await session.save(id, { allowExecutorManagement: true });
	expect(rejected).toEqual({
		kind: 'rejected',
		error: 'Invalid script policy',
		errorCode: 'VALIDATION_FAILED',
	});
	expect(session.row(id)?.snapshot).toBe(base);
	expect(session.row(id)?.uncertain).toBe(false);
	expect(session.row(id)?.saveError).toBe('Invalid script policy');
	expect(session.row(id)?.canSave).toBe(true);

	const missing = await session.save(id, { allowExecutorManagement: true });
	expect(missing).toEqual({
		kind: 'rejected',
		error: 'Executor not found',
		errorCode: 'EXECUTOR_NOT_FOUND',
	});
	expect(session.row(id)?.stale).toBe(true);
	expect(session.row(id)?.canSave).toBe(false);
	expect(await session.save(id, { allowExecutorManagement: true })).toEqual({
		kind: 'blocked',
		reason: 'stale',
	});
	expect(write).toHaveBeenCalledTimes(3);
	session.dispose();
});

it('fences reads and writes after executor replacement or deletion and drops late replies', async () => {
	const id = remoteId(1);
	const firstRead = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
	const secondRead = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
	const read = vi
		.fn<ExecutorPermissionsTransport['read']>()
		.mockReturnValueOnce(firstRead.promise)
		.mockReturnValueOnce(secondRead.promise);
	const { session, executors } = sessionFor([localExecutor, remoteExecutor(id)], read);
	const firstSignal = read.mock.calls[0][1];
	executors.applySnapshot([localExecutor, remoteExecutor(id, { instanceId: 'instance-two' })]);
	expect(firstSignal.aborted).toBe(true);
	expect(read).toHaveBeenCalledTimes(2);
	secondRead.resolve(policy(id, 'rev-new'));
	await settle();
	expect(session.row(id)?.snapshot?.policyRevision).toBe('rev-new');
	firstRead.resolve(policy(id, 'rev-old'));
	await settle();
	expect(session.row(id)?.snapshot?.policyRevision).toBe('rev-new');
	session.dispose();

	const writeId = remoteId(2);
	const writeDeferred = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
	const write = vi.fn<ExecutorPermissionsTransport['write']>(() => writeDeferred.promise);
	const loaded = policy(writeId, 'rev-1');
	const read2 = vi.fn(async () => loaded);
	const { session: writeSession, executors: writeExecutors } = sessionFor(
		[localExecutor, remoteExecutor(writeId)],
		read2,
		write,
	);
	await settle();
	const pendingSave = writeSession.save(writeId, { allowExecutorManagement: true });
	await settle();
	expect(write).toHaveBeenCalledOnce();
	const writeSignal = write.mock.calls[0][2];
	writeExecutors.applySnapshot([
		localExecutor,
		remoteExecutor(writeId, { instanceId: 'instance-two' }),
	]);
	expect(writeSignal.aborted).toBe(true);
	await settle();
	expect(read2).toHaveBeenCalledTimes(2);
	writeDeferred.resolve(policy(writeId, 'rev-2'));
	expect(await pendingSave).toEqual({ kind: 'blocked', reason: 'stale' });
	expect(writeSession.row(writeId)?.snapshot?.policyRevision).toBe('rev-1');
	expect(writeSession.row(writeId)?.saving).toBe(false);
	writeSession.dispose();

	const deleteId = remoteId(3);
	const deleteWrite = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
	const read3 = vi.fn(async () => policy(deleteId, 'rev-1'));
	const { session: deleteSession, executors: deleteExecutors } = sessionFor(
		[localExecutor, remoteExecutor(deleteId)],
		read3,
		vi.fn(() => deleteWrite.promise),
	);
	await settle();
	const pendingDeleteSave = deleteSession.save(deleteId, { allowExecutorManagement: true });
	await settle();
	deleteExecutors.applySnapshot([localExecutor]);
	expect(deleteSession.rows).toEqual([]);
	deleteWrite.resolve(policy(deleteId, 'rev-2'));
	expect(await pendingDeleteSave).toEqual({ kind: 'blocked', reason: 'stale' });
	expect(deleteSession.row(deleteId)).toBeUndefined();
	deleteSession.dispose();
});

it('fences stale auth tokens on reads, saves, and in-flight replies', async () => {
	const id = remoteId(1);
	const auth = testAuth('token-a');
	const read = vi.fn(async (executorId: string) => policy(executorId, 'rev-1'));
	const write = vi.fn(async (executorId: string) =>
		policy(executorId, 'rev-2', { allowExecutorManagement: true }),
	);
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read, write, auth);
	await settle();
	expect(session.row(id)?.canSave).toBe(true);
	auth.state.token = 'token-b';
	expect(await session.save(id, { allowExecutorManagement: true })).toEqual({
		kind: 'blocked',
		reason: 'stale',
	});
	expect(write).not.toHaveBeenCalled();
	expect(session.row(id)?.stale).toBe(true);
	expect(session.row(id)?.snapshot).toBeNull();
	expect(session.row(id)?.status).toBe('unavailable');
	expect(session.row(id)?.canSave).toBe(false);
	expect(await session.save(id, { allowExecutorManagement: true })).toEqual({
		kind: 'blocked',
		reason: 'stale',
	});
	expect(write).not.toHaveBeenCalled();
	await session.reload(id);
	expect(read).toHaveBeenCalledTimes(2);
	expect(session.row(id)?.snapshot?.policyRevision).toBe('rev-1');
	expect(session.row(id)?.stale).toBe(false);
	expect(session.row(id)?.canSave).toBe(true);
	await session.save(id, { allowExecutorManagement: true });
	expect(write).toHaveBeenCalledOnce();
	session.dispose();

	const readId = remoteId(2);
	const pendingRead = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
	const auth2 = testAuth('token-a');
	const read2 = vi.fn(() => pendingRead.promise);
	const { session: readSession } = sessionFor(
		[localExecutor, remoteExecutor(readId)],
		read2,
		vi.fn(),
		auth2,
	);
	auth2.state.token = 'token-b';
	pendingRead.resolve(policy(readId, 'rev-old'));
	await settle();
	expect(readSession.row(readId)?.snapshot).toBeNull();
	expect(readSession.row(readId)?.stale).toBe(true);
	expect(readSession.row(readId)?.status).toBe('unavailable');
	readSession.dispose();

	const writeId = remoteId(3);
	const pendingWrite = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
	const auth3 = testAuth('token-a');
	const { session: writeSession } = sessionFor(
		[localExecutor, remoteExecutor(writeId)],
		vi.fn(async () => policy(writeId, 'rev-1')),
		vi.fn(() => pendingWrite.promise),
		auth3,
	);
	await settle();
	const savePromise = writeSession.save(writeId, { allowExecutorManagement: true });
	await settle();
	auth3.state.token = 'token-b';
	pendingWrite.resolve(policy(writeId, 'rev-2'));
	expect(await savePromise).toEqual({ kind: 'uncertain', error: null });
	expect(writeSession.row(writeId)?.snapshot).toBeNull();
	expect(writeSession.row(writeId)?.stale).toBe(true);
	expect(writeSession.row(writeId)?.uncertain).toBe(true);
	expect(writeSession.row(writeId)?.canSave).toBe(false);
	writeSession.dispose();
});

it('reports unavailable loads without assuming Off and recovers through reload', async () => {
	const id = remoteId(1);
	const loaded = policy(id, 'rev-1');
	const read = vi
		.fn<ExecutorPermissionsTransport['read']>()
		.mockRejectedValueOnce(new Error('Unavailable'))
		.mockResolvedValueOnce(loaded);
	const write = vi.fn();
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read, write);
	await settle();
	expect(session.row(id)?.status).toBe('unavailable');
	expect(session.row(id)?.snapshot).toBeNull();
	expect(session.row(id)?.loadError).toBe('Unavailable');
	expect(session.row(id)?.canSave).toBe(false);
	expect(await session.save(id, { allowExecutorManagement: true })).toEqual({
		kind: 'blocked',
		reason: 'unavailable',
	});
	expect(write).not.toHaveBeenCalled();
	await session.reload(id);
	expect(read).toHaveBeenCalledTimes(2);
	expect(session.row(id)?.status).toBe('ready');
	expect(session.row(id)?.snapshot).toBe(loaded);
	expect(session.row(id)?.loadError).toBeNull();
	expect(session.row(id)?.canSave).toBe(true);
	session.dispose();
});

it('aborts pending work on dispose and ignores late replies', async () => {
	const id = remoteId(1);
	const pending = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
	const read = vi.fn<ExecutorPermissionsTransport['read']>(() => pending.promise);
	const { session } = sessionFor([localExecutor, remoteExecutor(id)], read);
	const signal = read.mock.calls[0][1];
	session.dispose();
	expect(signal.aborted).toBe(true);
	expect(session.rows).toEqual([]);
	pending.resolve(policy(id, 'rev-1'));
	await settle();
	expect(session.rows).toEqual([]);
	expect(await session.save(id, { allowExecutorManagement: true })).toEqual({
		kind: 'blocked',
		reason: 'stale',
	});
});
