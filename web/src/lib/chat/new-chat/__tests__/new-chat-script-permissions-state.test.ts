import { afterEach, describe, expect, it, vi } from 'vitest';
import { NewChatScriptPermissionsState } from '../new-chat-script-permissions-state.svelte';
import { getExecutorScriptPolicy, getWorkspaceScriptPolicy } from '$lib/api/script-permissions';
import {
	SCRIPT_PERMISSION_KEYS,
	cliPreset,
	scriptPreset,
	type ExecutorScriptPolicySnapshot,
	type ScriptRules,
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

function workspace(rules: ScriptRules): WorkspaceScriptPolicySnapshot {
	return {
		policyRevision: 'workspace-1',
		localScript: { scope: 'this-executor', rules },
		initialScript: { scope: 'this-executor', rules: scriptPreset('read-only') },
		initialCli: { scope: 'this-executor', rules: cliPreset('off') },
	};
}

function executor(rules: ScriptRules): ExecutorScriptPolicySnapshot {
	return {
		executorId: remoteId,
		policyRevision: 'executor-1',
		script: { scope: 'this-executor', rules },
		cliPermissions: { mode: 'off' },
		effectiveCliPermissions: {
			rules: cliPreset('off'),
			scope: 'this-executor',
			allowsManagement: false,
		},
		allowExecutorManagement: false,
	};
}

function expectedCeiling(rules: ScriptRules) {
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: rules[key] }]));
}

afterEach(() => {
	vi.clearAllMocks();
});

describe('NewChatScriptPermissionsState', () => {
	it('inherits by default and resets a dialog choice without carrying it forward', () => {
		const permissions = new NewChatScriptPermissionsState();
		expect(permissions.launchValue).toBeUndefined();
		permissions.setValue({ mode: 'custom', rules: scriptPreset('read-only') });
		expect(permissions.value).toEqual({ mode: 'executor' });
		permissions.limitsStatus = 'ready';
		permissions.setValue({ mode: 'custom', rules: scriptPreset('read-only') });
		expect(permissions.launchValue).toEqual({
			mode: 'custom',
			rules: scriptPreset('read-only'),
		});
		expect(permissions.canLaunch).toBe(true);
		permissions.reset();
		expect(permissions.value).toEqual({ mode: 'executor' });
		expect(permissions.canLaunch).toBe(true);
		expect(permissions.launchValue).toBeUndefined();
		permissions.dispose();
	});

	it('loads Local limits without making the launch choice wait for them', async () => {
		const pending = deferred<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy).mockReturnValueOnce(pending.promise);
		const permissions = new NewChatScriptPermissionsState();
		permissions.setValue({ mode: 'off' });
		permissions.selectExecutor('local');
		expect(permissions.launchValue).toEqual({ mode: 'off' });
		expect(permissions.ceiling).toBeUndefined();
		pending.resolve(workspace(scriptPreset('standard')));
		await vi.waitFor(() => {
			expect(permissions.ceiling).toEqual(expectedCeiling(scriptPreset('standard')));
		});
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
		local.resolve(workspace(scriptPreset('privileged')));
		await Promise.resolve();
		expect(permissions.ceiling).toBeUndefined();
		remote.resolve(executor(scriptPreset('read-only')));
		await vi.waitFor(() => {
			expect(permissions.ceiling).toEqual(expectedCeiling(scriptPreset('read-only')));
		});
		permissions.dispose();
	});

	it('keeps an explicit unavailable remote target off the Local policy API', async () => {
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		vi.mocked(getExecutorScriptPolicy).mockRejectedValueOnce(new Error('Invalid remote executor'));
		const permissions = new NewChatScriptPermissionsState();
		permissions.setValue({ mode: 'off' });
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
		expect(permissions.launchValue).toEqual({ mode: 'off' });
		permissions.dispose();
		warning.mockRestore();
	});

	it('retries failed limits for the same executor without changing Off', async () => {
		const warning = vi.spyOn(console, 'warn').mockImplementation(() => {});
		vi.mocked(getWorkspaceScriptPolicy)
			.mockRejectedValueOnce(new Error('Temporary policy failure'))
			.mockResolvedValueOnce(workspace(scriptPreset('standard')));
		const permissions = new NewChatScriptPermissionsState();
		permissions.setValue({ mode: 'off' });
		permissions.selectExecutor('local');
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('error'));
		expect(permissions.launchValue).toEqual({ mode: 'off' });
		permissions.retryLimits();
		expect(permissions.limitsStatus).toBe('loading');
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		expect(permissions.ceiling).toEqual(expectedCeiling(scriptPreset('standard')));
		expect(permissions.launchValue).toEqual({ mode: 'off' });
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
		permissions.dispose();
		warning.mockRestore();
	});

	it.each([
		{
			selected: scriptPreset('read-only'),
			destination: scriptPreset('privileged'),
			expected: scriptPreset('read-only'),
		},
		{
			selected: scriptPreset('standard'),
			destination: scriptPreset('read-only'),
			expected: scriptPreset('read-only'),
		},
	])('retains the chosen cap and intersects it with fresh destination limits', async ({ selected, destination, expected }) => {
		vi.mocked(getExecutorScriptPolicy).mockResolvedValueOnce(executor(destination));
		const permissions = new NewChatScriptPermissionsState();
		permissions.limitsStatus = 'ready';
		permissions.setValue({ mode: 'custom', rules: selected });
		permissions.selectExecutor(remoteId);
		expect(permissions.value).toEqual({ mode: 'custom', rules: selected });
		expect(permissions.canLaunch).toBe(false);
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		expect(permissions.value).toEqual({ mode: 'custom', rules: expected });
		expect(permissions.canLaunch).toBe(true);
		permissions.dispose();
	});

	it('revalidates on open and applies changed limits after retaining the draft ceiling', async () => {
		const refreshed = deferred<WorkspaceScriptPolicySnapshot>();
		vi.mocked(getWorkspaceScriptPolicy)
			.mockResolvedValueOnce(workspace(scriptPreset('standard')))
			.mockReturnValueOnce(refreshed.promise);
		const permissions = new NewChatScriptPermissionsState();
		permissions.selectExecutor('local');
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		permissions.setValue({ mode: 'custom', rules: scriptPreset('standard') });
		permissions.refreshLimits();
		expect(permissions.limitsStatus).toBe('loading');
		expect(permissions.ceiling).toEqual(expectedCeiling(scriptPreset('standard')));
		expect(permissions.value).toEqual({ mode: 'custom', rules: scriptPreset('standard') });
		refreshed.resolve(workspace(scriptPreset('read-only')));
		await vi.waitFor(() => expect(permissions.limitsStatus).toBe('ready'));
		expect(permissions.ceiling).toEqual(expectedCeiling(scriptPreset('read-only')));
		expect(permissions.value).toEqual({ mode: 'custom', rules: scriptPreset('read-only') });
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
		pending.resolve(workspace(scriptPreset('standard')));
		await Promise.resolve();
		expect(localSignal.aborted).toBe(true);
		expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(1);
		expect(getExecutorScriptPolicy).not.toHaveBeenCalled();
		expect(permissions.ceiling).toBeUndefined();
	});
});
