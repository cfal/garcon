import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
	getExecutorScriptPolicy,
	getWorkspaceScriptPolicy,
	setExecutorScriptPermissions,
	setScriptPermissionProfile,
	setWorkspaceScriptPermissions,
} from '$lib/api/script-permissions';
import { getRemoteSettings } from '$lib/api/settings.js';
import {
	clearAuthToken,
	setAuthDispatchAvailable,
	setAuthToken,
} from '$lib/auth/session';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture';
import type { ExecutorSnapshot } from '$shared/executors';
import {
	SCRIPT_PERMISSION_KEYS,
	type ExecutorScriptPolicySnapshot,
	type ScriptProfileRules,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import {
	BUILT_IN_PROFILES,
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

const AUTH_TOKEN = 'synthetic-token-one';
const secondRemote = {
	...remoteExecutor,
	id: '33333333-3333-4333-8333-333333333333',
	label: 'Lab',
} satisfies ExecutorSnapshot;

const ALL_DENY = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, 'deny']),
) as ScriptProfileRules;

function workspaceSnapshot(
	overrides: Partial<WorkspaceScriptPolicySnapshot> = {},
): WorkspaceScriptPolicySnapshot {
	return makeWorkspaceSnapshot({
		builtInProfiles: BUILT_IN_PROFILES.map((profile) => ({
			...profile,
			rules: { ...ALL_DENY },
		})),
		...overrides,
	});
}

function executorSnapshot(
	executorId: string,
	allowWorkspaceReads: boolean,
): ExecutorScriptPolicySnapshot {
	return {
		executorId,
		policyRevision: 'executor-one',
		scriptLimits: { allowWorkspaceReads },
		cliPermissions: { mode: 'off' },
		effectiveCliPermissions: {
			scope: 'this-executor',
			allowsManagement: false,
			rules: {
				chat_metadata: 'deny',
				transcripts: 'deny',
				read_tickets: 'deny',
				write_tickets: 'deny',
				execution: 'deny',
				control: 'deny',
				read_schedules: 'deny',
				write_schedules: 'deny',
				provider_permissions: 'deny',
				maintenance: 'deny',
				workspace_read: 'deny',
			},
		},
		allowExecutorManagement: false,
	};
}

let serverSnapshot = workspaceSnapshot();
let remoteSnapshot = makeRemoteSettingsSnapshot();

function executorRow(executorId: string): HTMLElement {
	const row = document.querySelector<HTMLElement>(`[data-permission-executor="${executorId}"]`);
	if (!row) throw new Error(`Missing executor row ${executorId}`);
	return row;
}

function renderSection(options: {
	executors: ExecutorsStore;
	appShell?: ReturnType<typeof createAppShellStore>;
}) {
	const appShell = options.appShell ?? createAppShellStore();
	if (!appShell.showSettings) appShell.openSettings('permissions');
	const remoteSettings = new RemoteSettingsStore();
	remoteSettings.applySnapshot(remoteSnapshot);
	render(PermissionsSettingsSectionTestHost, {
		appShell,
		remoteSettings,
		executors: options.executors,
	});
	return { appShell, remoteSettings, executors: options.executors };
}

async function waitForExecutorReady(executorId: string, label: string): Promise<void> {
	await waitFor(() => {
		const row = document.querySelector<HTMLElement>(`[data-permission-executor="${executorId}"]`);
		if (!row) throw new Error(`Missing executor row ${executorId}`);
		expect(
			within(row).getByRole('combobox', { name: `CLI access for ${label}` }),
		).toBeTruthy();
	});
}

beforeEach(() => {
	vi.clearAllMocks();
	localStorage.clear();
	clearAuthToken();
	setAuthDispatchAvailable(true);
	setAuthToken(AUTH_TOKEN);
	serverSnapshot = workspaceSnapshot();
	remoteSnapshot = makeRemoteSettingsSnapshot();
	vi.mocked(getWorkspaceScriptPolicy).mockImplementation(async () => serverSnapshot);
	vi.mocked(getRemoteSettings).mockImplementation(async () => remoteSnapshot);
	vi.mocked(setWorkspaceScriptPermissions).mockResolvedValue(serverSnapshot);
	vi.mocked(setScriptPermissionProfile).mockResolvedValue(serverSnapshot);
	vi.mocked(getExecutorScriptPolicy).mockImplementation(async (executorId) =>
		executorSnapshot(executorId, true),
	);
	vi.mocked(setExecutorScriptPermissions).mockImplementation(async (executorId, request) => ({
		...executorSnapshot(executorId, request.scriptLimits.allowWorkspaceReads),
		...request,
		executorId,
	}));
});

describe('PermissionsSettingsSection executor enumeration', () => {
	it('surfaces a retryable list error, keeps Local unknown and resolves a deferred target after retry', async () => {
		const deferred = Promise.withResolvers<readonly ExecutorSnapshot[]>();
		const read = vi
			.fn<() => Promise<readonly ExecutorSnapshot[]>>()
			.mockRejectedValueOnce(new Error('Discovery failed'))
			.mockReturnValueOnce(deferred.promise);
		const executors = new ExecutorsStore(read);
		await executors.refresh();
		const appShell = createAppShellStore();
		appShell.openSettings('permissions', {
			section: 'executors',
			executorId: remoteExecutor.id,
		});
		renderSection({ executors, appShell });
		await screen.findByRole('heading', { name: 'Executor permissions' });
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(
			'Could not load executors. Remote hosts and their permissions are unknown.',
		);
		expect(within(executorRow('local')).getByText('Unknown')).toBeTruthy();
		expect(within(executorRow('local')).queryByText('Ready')).toBeNull();
		expect(appShell.permissionTarget).toMatchObject({
			section: 'executors',
			executorId: remoteExecutor.id,
		});
		expect(screen.queryByText('The requested executor is no longer available.')).toBeNull();
		const retry = within(alert).getByRole<HTMLButtonElement>('button', { name: 'Retry' });
		await fireEvent.click(retry);
		await waitFor(() => expect(retry.disabled).toBe(true));
		expect(within(executorRow('local')).getByText('Unknown')).toBeTruthy();
		expect(appShell.permissionTarget).toMatchObject({
			section: 'executors',
			executorId: remoteExecutor.id,
		});
		deferred.resolve([localExecutor, remoteExecutor]);
		await waitFor(() =>
			expect(document.activeElement?.getAttribute('data-permission-executor')).toBe(
				remoteExecutor.id,
			),
		);
		expect(appShell.permissionTarget).toBeNull();
		expect(screen.queryByText('The requested executor is no longer available.')).toBeNull();
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
		expect(within(executorRow('local')).getByText('Ready')).toBeTruthy();
		expect(read).toHaveBeenCalledTimes(2);
	});

	it('falls back to a missing-target notice only after a successful confirmed list', async () => {
		const read = vi
			.fn<() => Promise<readonly ExecutorSnapshot[]>>()
			.mockRejectedValueOnce(new Error('Discovery failed'))
			.mockResolvedValueOnce([localExecutor]);
		const executors = new ExecutorsStore(read);
		await executors.refresh();
		const appShell = createAppShellStore();
		appShell.openSettings('permissions', {
			section: 'executors',
			executorId: remoteExecutor.id,
		});
		renderSection({ executors, appShell });
		const alert = await screen.findByRole('alert');
		expect(appShell.permissionTarget).not.toBeNull();
		await fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
		expect(
			await screen.findByText('The requested executor is no longer available.'),
		).toBeTruthy();
		expect(appShell.permissionTarget).toBeNull();
		expect(document.activeElement?.tagName).toBe('H2');
		expect(document.activeElement?.textContent?.trim()).toBe('Executor permissions');
		expect(within(executorRow('local')).getByText('Ready')).toBeTruthy();
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
	});

	it('keeps a stale same-owner list distinct while waiting for a confirmed retry and preserves drafts', async () => {
		const read = vi
			.fn<() => Promise<readonly ExecutorSnapshot[]>>()
			.mockResolvedValueOnce([localExecutor, remoteExecutor])
			.mockRejectedValueOnce(new Error('Refresh failed'))
			.mockResolvedValueOnce([localExecutor, remoteExecutor, secondRemote]);
		const executors = new ExecutorsStore(read);
		await executors.refresh();
		const { appShell } = renderSection({ executors });
		await screen.findByRole('heading', { name: 'Executor permissions' });
		await waitForExecutorReady(remoteExecutor.id, 'Worker');
		const scope = (await screen.findByRole('combobox', {
			name: 'Execution scope',
		})) as HTMLSelectElement;
		await fireEvent.change(scope, { target: { value: 'all-executors' } });
		await executors.refresh();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(
			'Could not refresh executors. Showing the last confirmed hosts. Unresolved hosts stay unknown.',
		);
		expect(within(executorRow('local')).getByText('Ready')).toBeTruthy();
		expect(
			within(executorRow(remoteExecutor.id)).getByRole('combobox', {
				name: 'CLI access for Worker',
			}),
		).toBeTruthy();
		expect(scope.value).toBe('all-executors');

		appShell.openSettings('permissions', {
			section: 'executors',
			executorId: secondRemote.id,
		});
		await tick();
		expect(appShell.permissionTarget).toMatchObject({
			section: 'executors',
			executorId: secondRemote.id,
		});
		expect(screen.queryByText('The requested executor is no longer available.')).toBeNull();

		appShell.openSettings('permissions', {
			section: 'executors',
			executorId: remoteExecutor.id,
		});
		await waitFor(() =>
			expect(document.activeElement?.getAttribute('data-permission-executor')).toBe(
				remoteExecutor.id,
			),
		);
		expect(appShell.permissionTarget).toBeNull();

		appShell.openSettings('permissions', {
			section: 'executors',
			executorId: secondRemote.id,
		});
		await tick();
		expect(appShell.permissionTarget).toMatchObject({
			section: 'executors',
			executorId: secondRemote.id,
		});
		await fireEvent.click(within(alert).getByRole('button', { name: 'Retry' }));
		await waitFor(() =>
			expect(document.activeElement?.getAttribute('data-permission-executor')).toBe(
				secondRemote.id,
			),
		);
		expect(appShell.permissionTarget).toBeNull();
		expect(scope.value).toBe('all-executors');
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
		expect(read).toHaveBeenCalledTimes(3);
	});
});
