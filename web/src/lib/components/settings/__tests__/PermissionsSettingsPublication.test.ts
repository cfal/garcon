import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import {
	getExecutorScriptPolicy,
	getWorkspaceScriptPolicy,
	setExecutorScriptPermissions,
	setWorkspaceScriptPermissions,
} from '$lib/api/script-permissions';
import { getRemoteSettings } from '$lib/api/settings.js';
import { clearAuthToken, setAuthDispatchAvailable, setAuthToken } from '$lib/auth/session';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { CLI_PERMISSION_KEYS, type EffectiveCliPermissions } from '$shared/script-permissions';
import {
	makeRemoteSettings,
	makeWorkspaceSnapshot,
} from '../../permissions/__tests__/permissions-settings-session-fixture';
import PermissionsSettingsSectionTestHost from './PermissionsSettingsSectionTestHost.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(),
	setWorkspaceScriptPermissions: vi.fn(),
	setScriptPermissionProfile: vi.fn(),
	getExecutorScriptPolicy: vi.fn(),
	setExecutorScriptPermissions: vi.fn(),
}));

vi.mock('$lib/api/settings.js', () => ({
	getRemoteSettings: vi.fn(),
	updateRemoteSettings: vi.fn(),
}));

it('holds a Global worker draft through unavailable reviews until delayed CLI defaults publish', async () => {
	clearAuthToken();
	setAuthDispatchAvailable(true);
	setAuthToken('synthetic-token');
	const initial = makeWorkspaceSnapshot({ cliDefaults: { scope: 'this-executor', rules: {} } });
	const published = makeWorkspaceSnapshot({
		policyRevision: '11',
		cliDefaults: { scope: 'this-executor', rules: { execution: 'allow' } },
	});
	let publishing = false;
	vi.mocked(getWorkspaceScriptPolicy)
		.mockResolvedValueOnce(initial)
		.mockImplementation(async () => {
			if (publishing) throw new ApiError(503, 'Unavailable', 'UNAVAILABLE', undefined, true);
			return published;
		});
	vi.mocked(setWorkspaceScriptPermissions).mockImplementation(async () => {
		publishing = true;
		throw new Error('Lost response after admission');
	});
	const worker = {
		executorId: remoteExecutor.id,
		policyRevision: 'worker-1',
		cliPermissions: { mode: 'off' },
		scriptLimits: { allowWorkspaceReads: false },
		allowExecutorManagement: false,
		effectiveCliPermissions: {
			scope: 'this-executor',
			allowsManagement: false,
			rules: Object.fromEntries(
				CLI_PERMISSION_KEYS.map((key) => [key, 'deny']),
			) as EffectiveCliPermissions['rules'],
		},
	} as const;
	vi.mocked(getExecutorScriptPolicy).mockResolvedValue(worker);
	vi.mocked(setExecutorScriptPermissions).mockImplementation(async (_, request) => ({
		...worker,
		...request,
		policyRevision: 'worker-2',
		effectiveCliPermissions: {
			...worker.effectiveCliPermissions,
			rules: { ...worker.effectiveCliPermissions.rules, execution: 'allow' },
		},
	}));
	const settings = makeRemoteSettings();
	vi.mocked(getRemoteSettings).mockResolvedValue(settings);
	const remoteSettings = new RemoteSettingsStore();
	remoteSettings.applySnapshot(settings);
	const appShell = createAppShellStore();
	appShell.openSettings('permissions');
	const executors = new ExecutorsStore();
	executors.applySnapshot([localExecutor, remoteExecutor]);
	render(PermissionsSettingsSectionTestHost, { appShell, remoteSettings, executors });

	const mode = await screen.findByRole<HTMLSelectElement>('combobox', {
		name: 'CLI access for Worker',
	});
	await fireEvent.change(mode, { target: { value: 'global' } });
	const defaults = within(screen.getByRole('region', { name: 'Remote CLI defaults' }));
	await fireEvent.click(defaults.getByRole('button', { name: 'Edit 11 rules' }));
	await fireEvent.click(defaults.getByText('Execution (3)'));
	const execution = defaults.getByRole('group', { name: 'Start and resume' });
	await fireEvent.click(within(execution).getByRole('radio', { name: 'Allow' }));
	await fireEvent.click(defaults.getByRole('button', { name: 'Save CLI defaults' }));
	const review = await screen.findByRole<HTMLButtonElement>('button', { name: 'Review' });
	expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
	expect(vi.mocked(setWorkspaceScriptPermissions).mock.calls[0][0].cliDefaults).toEqual(
		published.cliDefaults,
	);
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save Worker' });
	async function expectBlocked() {
		expect(mode.value).toBe('global');
		expect(save.disabled).toBe(true);
		await fireEvent.click(save);
		expect(screen.queryByRole('button', { name: 'Save and widen access' })).toBeNull();
		expect(setExecutorScriptPermissions).not.toHaveBeenCalled();
	}
	await expectBlocked();
	await fireEvent.click(review);
	await waitFor(() => expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(3));
	await waitFor(() => expect(review.disabled).toBe(false));
	await expectBlocked();

	publishing = false;
	await expectBlocked();
	await fireEvent.click(review);
	await waitFor(() => expect(save.disabled).toBe(false));
	expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(4);
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();
	expect(mode.value).toBe('global');
	await fireEvent.click(save);
	expect(screen.getByText('Allows Start and resume through garcon-cli.')).toBeTruthy();
	expect(setExecutorScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Save and widen access' }));
	await waitFor(() => expect(setExecutorScriptPermissions).toHaveBeenCalledOnce());
	expect(vi.mocked(setExecutorScriptPermissions).mock.calls[0][1].cliPermissions).toEqual({
		mode: 'global',
	});
});
