import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, expect, it, vi } from 'vitest';
import { getWorkspaceScriptPolicy, setWorkspaceScriptPermissions } from '$lib/api/script-permissions';
import type { WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
import WorkspaceScriptPermissionSettingsTestHost from './WorkspaceScriptPermissionSettingsTestHost.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(),
	setWorkspaceScriptPermissions: vi.fn(),
}));

const snapshot = {
	masterEnabled: true,
	scriptPolicyConfigured: false,
	scriptsEnabled: false,
	scriptDefaults: { read_chat: 'deny' },
	localScriptLimits: { allowWorkspaceReads: false },
	cliDefaults: { scope: 'all-executors', rules: { transcripts: 'allow' } },
	policyRevision: 'workspace-one',
} satisfies WorkspaceScriptPolicySnapshot;

beforeEach(() => {
	vi.clearAllMocks();
	vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(snapshot);
	vi.mocked(setWorkspaceScriptPermissions).mockImplementation(async ({ configureScriptPolicy, ...policy }) => ({
		...policy,
		masterEnabled: true,
		scriptPolicyConfigured: configureScriptPolicy === true,
		policyRevision: 'workspace-two',
	}));
});

it('enables scripts through dedicated CAS without changing unrelated CLI defaults', async () => {
	const refreshLatest = vi.fn().mockResolvedValue(undefined);
	render(WorkspaceScriptPermissionSettingsTestHost, {
		kind: 'scripts',
		settings: { refreshLatest, snapshot: { features: { agentCommands: { enabled: true } } } } as unknown as RemoteSettingsStore,
	});
	expect(getWorkspaceScriptPolicy).not.toHaveBeenCalled();
	await screen.findByRole('switch', { name: 'Enable scheduling' });
	await fireEvent.click(screen.getByText('Script defaults'));
	const enabled = await screen.findByRole('switch', { name: 'Enable scripts' });
	await fireEvent.click(enabled);
	expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Apply command rules' }));
	await waitFor(() => expect(refreshLatest).toHaveBeenCalledOnce());
	const { masterEnabled: _, scriptPolicyConfigured: _configured, ...saved } = snapshot;
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		{ ...saved, configureScriptPolicy: true, scriptsEnabled: true },
		expect.any(AbortSignal),
	);
	await fireEvent.click(screen.getByText('Script defaults'));
	await waitFor(() => expect(screen.queryByRole('switch', { name: 'Enable scripts' })).toBeNull());
	expect(screen.queryByRole('switch', { name: 'Enable scheduling' })).toBeNull();
});

it('can adopt unchanged defaults while scripts stay off and retains legacy settings after a failed save', async () => {
	vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(new Error('Not saved'));
	const refreshLatest = vi.fn().mockResolvedValue(undefined);
	render(WorkspaceScriptPermissionSettingsTestHost, {
		kind: 'scripts',
		settings: { refreshLatest, snapshot: { features: { agentCommands: { enabled: true } } } } as unknown as RemoteSettingsStore,
	});
	await fireEvent.click(await screen.findByText('Script defaults'));
	await fireEvent.click(await screen.findByRole('button', { name: 'Apply command rules' }));
	await screen.findByText('Not saved');
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		expect.objectContaining({ configureScriptPolicy: true, scriptsEnabled: false }),
		expect.any(AbortSignal),
	);
	expect(refreshLatest).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByText('Script defaults'));
	await screen.findByRole('switch', { name: 'Enable scheduling' });
});

it('keeps script enablement and limits while changing CLI defaults', async () => {
	const refreshLatest = vi.fn().mockResolvedValue(undefined);
	render(WorkspaceScriptPermissionSettingsTestHost, {
		kind: 'cli',
		settings: { refreshLatest } as unknown as RemoteSettingsStore,
	});
	await fireEvent.change(await screen.findByRole('combobox', { name: 'Execution scope' }), {
		target: { value: 'this-executor' },
	});
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(refreshLatest).toHaveBeenCalledOnce());
	const { masterEnabled: _, scriptPolicyConfigured: _configured, ...saved } = snapshot;
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		{ ...saved, cliDefaults: { ...saved.cliDefaults, scope: 'this-executor' } },
		expect.any(AbortSignal),
	);
});
