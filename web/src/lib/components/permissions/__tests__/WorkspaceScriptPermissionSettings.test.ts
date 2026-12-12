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
	scriptsEnabled: false,
	scriptDefaults: { read_chat: 'deny' },
	localScriptLimits: { allowWorkspaceReads: false },
	cliDefaults: { scope: 'all-executors', rules: { transcripts: 'allow' } },
	policyRevision: 'workspace-one',
} satisfies WorkspaceScriptPolicySnapshot;

beforeEach(() => {
	vi.clearAllMocks();
	vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(snapshot);
	vi.mocked(setWorkspaceScriptPermissions).mockImplementation(async (policy) => ({
		...policy,
		masterEnabled: true,
		policyRevision: 'workspace-two',
	}));
});

it('enables scripts through dedicated CAS without changing unrelated CLI defaults', async () => {
	const refreshLatest = vi.fn().mockResolvedValue(undefined);
	render(WorkspaceScriptPermissionSettingsTestHost, {
		kind: 'scripts',
		settings: { refreshLatest } as unknown as RemoteSettingsStore,
	});
	const enabled = await screen.findByRole('switch', { name: 'Enable scripts' });
	await fireEvent.click(enabled);
	expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(refreshLatest).toHaveBeenCalledOnce());
	const { masterEnabled: _, ...saved } = snapshot;
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		{ ...saved, scriptsEnabled: true },
		expect.any(AbortSignal),
	);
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
	const { masterEnabled: _, ...saved } = snapshot;
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		{ ...saved, cliDefaults: { ...saved.cliDefaults, scope: 'this-executor' } },
		expect.any(AbortSignal),
	);
});
