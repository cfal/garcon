import { afterEach, describe, expect, it, vi } from 'vitest';
import { NewChatScriptPermissionsState } from '../new-chat-script-permissions-state.svelte';
import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import { scriptLimitPolicy } from '$lib/permissions/script-limit';
import {
	cliPreset,
	scriptPreset,
	type ExecutorScriptPolicySnapshot,
	type ScriptLimit,
	type ScriptPermissions,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';

vi.mock('$lib/api/script-permissions', () => ({
	getExecutorScriptPolicy: vi.fn(),
	getWorkspaceScriptPolicy: vi.fn(),
}));

const remoteId = '00000000-0000-4000-8000-000000000001';

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (reason: unknown) => void;
	const promise = new Promise<T>((done, fail) => {
		resolve = done;
		reject = fail;
	});
	return { promise, resolve, reject };
}

function workspace(limit: ScriptLimit): WorkspaceScriptPolicySnapshot {
	return {
		policyRevision: 'workspace-1',
		localScript: { scope: 'this-executor', limit },
		initialScript: { scope: 'this-executor', limit: 'read-only' },
		initialCli: { scope: 'this-executor', rules: cliPreset('off') },
	};
}

function executor(limit: ScriptLimit): ExecutorScriptPolicySnapshot {
	return {
		executorId: remoteId,
		policyRevision: 'executor-1',
		script: { scope: 'this-executor', limit },
		cliPermissions: { mode: 'off' },
		effectiveCliPermissions: {
			rules: cliPreset('off'),
			scope: 'this-executor',
			allowsManagement: false,
		},
		allowExecutorManagement: false,
	};
}

afterEach(() => {
	vi.clearAllMocks();
});

describe('NewChatScriptPermissionsState', () => {
	it('inherits by default and stores presets by name while guarding Custom on ready limits', () => {
		const permissions = new NewChatScriptPermissionsState();
		expect(permissions.value).toBe('executor');
		expect(permissions.launchValue).toBeUndefined();
		permissions.setValue({ rules: scriptPreset('read-only') });
		expect(permissions.value).toBe('executor');
		permissions.setValue('read-only');
		expect(permissions.value).toBe('read-only');
		expect(permissions.launchValue).toBe('read-only');
		expect(permissions.canLaunch).toBe(true);
		permissions.limitsStatus = 'loading';
		expect(permissions.canLaunch).toBe(true);
		permissions.limitsStatus = 'error';
		permissions.setValue('privileged');
		expect(permissions.value).toBe('privileged');
		expect(permissions.canLaunch).toBe(true);
		permissions.limitsStatus = 'ready';
		permissions.setValue({ rules: scriptPreset('read-only') });
		expect(permissions.launchValue).toEqual({ rules: scriptPreset('read-only') });
		expect(permissions.canLaunch).toBe(true);
		permissions.limitsStatus = 'loading';
		expect(permissions.canLaunch).toBe(false);
		permissions.reset();
		expect(permissions.value).toBe('executor');
		expect(permissions.canLaunch).toBe(true);
		expect(permissions.launchValue).toBeUndefined();
		permissions.dispose();
	});

	it('loads Local limits without making the launch choice wait for them', async () => {
		const pending = deferred<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(pending.promise);
		const permissions = new NewChatScriptPermissionsState();
		permissions.setValue('off');
		permissions.selectExecutor('local');
		expect(permissions.launchValue).toBe('off');
		expect(permissions.ceiling).toBeUndefined();
		pending.resolve(workspace('standard'));
		await vi.waitFor(() => {
			expect(permissions.ceiling).toEqual(scriptLimitPolicy('standard'));
		});
		permissions.dispose();
	});

	it('builds a disabled ceiling when the executor limit is Off', async () => {
		vi.mocked(getWorkspaceScriptPolicy).mockResolvedValueOnce(workspace('off'));
		const permissions = new NewChatScriptPermissionsState();
		permissions.selectExecutor('local');
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		expect(permissions.ceiling?.enabled).toBe(false);
		expect(
			permissions.ceiling &&
				Object.values(permissions.ceiling.rules).every((rule) => rule.value === 'deny'),
		).toBe(true);
		permissions.dispose();
	});

	it('aborts and fences stale limits across executor switches', async () => {
		const local = deferred<WorkspaceScriptPolicySnapshot>();
		const remote = deferred<ExecutorScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(local.promise);
		vi.mocked(getExecutorScriptPolicy).mockReturnValueOnce(remote.promise);
		const permissions = new NewChatScriptPermissionsState();
		permissions.selectExecutor('local');
		const localSignal = vi.mocked(getWorkspaceScriptPolicy).mock.calls[0][0];
		permissions.selectExecutor(remoteId);
		expect(localSignal.aborted).toBe(true);
		expect(getExecutorScriptPolicy).toHaveBeenCalledExactlyOnceWith(
			remoteId,
			expect.any(AbortSignal),
		);
		local.resolve(workspace('privileged'));
		await Promise.resolve();
		expect(permissions.ceiling).toBeUndefined();
		remote.resolve(executor('read-only'));
		await vi.waitFor(() => {
			expect(permissions.ceiling).toEqual(scriptLimitPolicy('read-only'));
		});
		permissions.dispose();
	});

	it('keeps an explicit unavailable remote target off the Local policy API', async () => {
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		vi.mocked(getExecutorScriptPolicy).mockRejectedValueOnce(new Error('Invalid remote executor'));
		const permissions = new NewChatScriptPermissionsState();
		permissions.setValue('off');
		permissions.selectExecutor('removed-executor');
		await vi.waitFor(() => {
			expect(getExecutorScriptPolicy).toHaveBeenCalledExactlyOnceWith(
				'removed-executor',
				expect.any(AbortSignal),
			);
		});
		await vi.waitFor(() => expect(warning).toHaveBeenCalledOnce());
		expect(getWorkspaceScriptPolicy).not.toHaveBeenCalled();
		expect(permissions.ceiling).toBeUndefined();
		expect(permissions.launchValue).toBe('off');
		permissions.dispose();
		warning.mockRestore();
	});

	it('retries failed limits for the same executor without changing Off', async () => {
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockRejectedValueOnce(new Error('Temporary policy failure'))
			.mockResolvedValueOnce(workspace('standard'));
		const permissions = new NewChatScriptPermissionsState();
		permissions.setValue('off');
		permissions.selectExecutor('local');
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('error'));
		expect(permissions.launchValue).toBe('off');
		permissions.retryLimits();
		expect(permissions.limitsStatus).toBe('loading');
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		expect(permissions.ceiling).toEqual(scriptLimitPolicy('standard'));
		expect(permissions.launchValue).toBe('off');
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		permissions.dispose();
		warning.mockRestore();
	});

	const cases: { selected: ScriptPermissions }[] = [
		{ selected: 'standard' },
		{ selected: { rules: { ...scriptPreset('standard'), read_chats: 'deny' } } },
	];
	it.each(cases)(
		'preserves a chosen restriction $selected across an executor switch',
		async ({ selected }) => {
			vi.mocked(getExecutorScriptPolicy).mockResolvedValueOnce(executor('read-only'));
			const permissions = new NewChatScriptPermissionsState();
			permissions.limitsStatus = 'ready';
			permissions.setValue(selected);
			permissions.selectExecutor(remoteId);
			expect(permissions.value).toEqual(selected);
			await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
			expect(permissions.ceiling).toEqual(scriptLimitPolicy('read-only'));
			expect(permissions.value).toEqual(selected);
			expect(permissions.canLaunch).toBe(true);
			permissions.dispose();
		},
	);

	it('revalidates on open and applies changed limits after retaining the draft ceiling', async () => {
		const refreshed = deferred<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(workspace('standard'))
			.mockReturnValueOnce(refreshed.promise);
		const permissions = new NewChatScriptPermissionsState();
		permissions.selectExecutor('local');
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		permissions.setValue({ rules: scriptPreset('standard') });
		permissions.refreshLimits();
		expect(permissions.limitsStatus).toBe('loading');
		expect(permissions.ceiling).toEqual(scriptLimitPolicy('standard'));
		expect(permissions.value).toEqual({ rules: scriptPreset('standard') });
		refreshed.resolve(workspace('read-only'));
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		expect(permissions.ceiling).toEqual(scriptLimitPolicy('read-only'));
		permissions.dispose();
	});

	it('does not start or accept work after disposal', async () => {
		const pending = deferred<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(pending.promise);
		const permissions = new NewChatScriptPermissionsState();
		permissions.selectExecutor('local');
		const localSignal = vi.mocked(getWorkspaceScriptPolicy).mock.calls[0][0];
		permissions.dispose();
		permissions.selectExecutor(remoteId);
		permissions.retryLimits();
		pending.resolve(workspace('standard'));
		await Promise.resolve();
		expect(localSignal.aborted).toBe(true);
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(1);
		expect(getExecutorScriptPolicy).not.toHaveBeenCalled();
		expect(permissions.ceiling).toBeUndefined();
	});
});
