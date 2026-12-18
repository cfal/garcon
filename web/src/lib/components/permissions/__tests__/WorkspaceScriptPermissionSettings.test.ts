import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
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

function renderScriptSettings() {
	const refreshLatest = vi.fn().mockResolvedValue(undefined);
	const agentCommands = { enabled: true, chatIdDiscovery: true, tickets: true };
	render(WorkspaceScriptPermissionSettingsTestHost, {
		kind: 'scripts',
		settings: { refreshLatest, snapshot: { features: { agentCommands } } } as unknown as RemoteSettingsStore,
	});
	return refreshLatest;
}

function expectCommandSwitchesDisabled(disabled: boolean) {
	const tickets = screen.getByRole('switch', { name: 'Allow agent ticket changes' });
	const master = screen.getByRole('switch', { name: 'Enable agent commands' });
	expect(tickets.matches(':disabled')).toBe(disabled);
	expect(master.matches(':disabled')).toBe(disabled);
}

it('enables scripts through dedicated CAS without changing unrelated CLI defaults', async () => {
	const refreshLatest = renderScriptSettings();
	expect(getWorkspaceScriptPolicy).not.toHaveBeenCalled();
	await screen.findByRole('switch', { name: 'Enable chat ID auto-discovery' });
	await fireEvent.click(screen.getByText('Script defaults'));
	const enabled = await screen.findByRole('switch', { name: 'Enable scripts' });
	const discoveryHint = /Get this chat's ID.*chat_id.*replaces the chat ID auto-discovery switch/;
	expect(screen.getByText(discoveryHint)).toBeTruthy();
	expect(screen.queryByRole('switch', { name: 'Enable chat ID auto-discovery' })).toBeNull();
	expectCommandSwitchesDisabled(true);
	await fireEvent.click(enabled);
	expect(setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Apply script defaults' }));
	await waitFor(() => expect(refreshLatest).toHaveBeenCalledOnce());
	await screen.findByRole('button', { name: 'Save' });
	expect(screen.queryByText(discoveryHint)).toBeNull();
	const { masterEnabled: _, scriptPolicyConfigured: _configured, ...saved } = snapshot;
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		{ ...saved, configureScriptPolicy: true, scriptsEnabled: true },
		expect.any(AbortSignal),
	);
	await fireEvent.click(screen.getByText('Script defaults'));
	await waitFor(() => expect(screen.queryByRole('switch', { name: 'Enable scripts' })).toBeNull());
	expectCommandSwitchesDisabled(false);
	expect(screen.queryByRole('switch', { name: 'Enable chat ID auto-discovery' })).toBeNull();
});

it('refreshes a conflicting revision without discarding edits or retrying the write', async () => {
	renderScriptSettings();
	await fireEvent.click(screen.getByText('Script defaults'));
	const start = await screen.findByRole('combobox', { name: 'Start chat' });
	await fireEvent.change(start, { target: { value: 'deny' } });
	vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(new ApiError(409, 'Conflict'));
	vi.mocked(getWorkspaceScriptPolicy).mockRejectedValueOnce(new Error('Refresh failed')).mockResolvedValueOnce({
		...snapshot,
		scriptDefaults: { write_tickets: 'deny' },
		policyRevision: 'new-revision',
	});
	const apply = screen.getByRole('button', { name: 'Apply script defaults' });
	await fireEvent.click(apply);
	await screen.findByText('Refresh failed');
	await fireEvent.click(apply);
	await screen.findByText(/Review the refreshed defaults/);
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledOnce();
	expect((screen.getByRole('combobox', { name: 'Write tickets' }) as HTMLSelectElement).value).toBe('deny');
	await fireEvent.click(apply);
	expect(setWorkspaceScriptPermissions).toHaveBeenLastCalledWith(
		expect.objectContaining({
			policyRevision: 'new-revision',
			scriptsEnabled: false,
			scriptDefaults: { start_chat: 'deny', write_tickets: 'deny' },
		}),
		expect.any(AbortSignal),
	);
});

it('keeps discovery available after a failed initial save with scripts off', async () => {
	vi.mocked(setWorkspaceScriptPermissions).mockRejectedValueOnce(new Error('Not saved'));
	const refreshLatest = renderScriptSettings();
	await fireEvent.click(await screen.findByText('Script defaults'));
	await fireEvent.click(await screen.findByRole('button', { name: 'Apply script defaults' }));
	await screen.findByText('Not saved');
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		expect.objectContaining({ configureScriptPolicy: true, scriptsEnabled: false }),
		expect.any(AbortSignal),
	);
	expect(refreshLatest).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByText('Script defaults'));
	await screen.findByRole('switch', { name: 'Enable chat ID auto-discovery' });
});

it('applies unchanged defaults without enabling scripts and replaces the discovery switch', async () => {
	const refreshLatest = renderScriptSettings();
	await fireEvent.click(screen.getByText('Script defaults'));
	await fireEvent.click(await screen.findByRole('button', { name: 'Apply script defaults' }));
	await waitFor(() => expect(refreshLatest).toHaveBeenCalledOnce());
	expect(setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
		expect.objectContaining({ configureScriptPolicy: true, scriptsEnabled: false }),
		expect.any(AbortSignal),
	);
	expect(screen.getByRole('switch', { name: 'Enable scripts' }).getAttribute('aria-checked')).toBe('false');
	await fireEvent.click(screen.getByText('Script defaults'));
	await waitFor(() => expect(screen.queryByRole('switch', { name: 'Enable scripts' })).toBeNull());
	expectCommandSwitchesDisabled(false);
	expect(screen.queryByRole('switch', { name: 'Enable chat ID auto-discovery' })).toBeNull();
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
