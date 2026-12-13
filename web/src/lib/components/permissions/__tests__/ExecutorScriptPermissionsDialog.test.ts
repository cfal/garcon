import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, expect, it, vi } from 'vitest';
import {
	getExecutorScriptPolicy,
	getWorkspaceScriptPolicy,
	setExecutorScriptPermissions,
} from '$lib/api/script-permissions';
import { CLI_PERMISSION_KEYS, type ExecutorScriptPolicySnapshot, type WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
import ExecutorScriptPermissionsDialog from '../ExecutorScriptPermissionsDialog.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getExecutorScriptPolicy: vi.fn(),
	getWorkspaceScriptPolicy: vi.fn(),
	setExecutorScriptPermissions: vi.fn(),
}));

const executorId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const workspace = {
	masterEnabled: true,
	scriptPolicyConfigured: false,
	scriptsEnabled: false,
	scriptDefaults: {},
	localScriptLimits: { allowWorkspaceReads: false },
	cliDefaults: { rules: {}, scope: 'this-executor' },
	policyRevision: 'workspace-one',
} satisfies WorkspaceScriptPolicySnapshot;
const executor = {
	executorId,
	scriptLimits: { allowWorkspaceReads: false },
	cliPermissions: { mode: 'off' },
	effectiveCliPermissions: {
		allowsManagement: false,
		scope: 'this-executor',
		rules: Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, 'deny'])) as
			ExecutorScriptPolicySnapshot['effectiveCliPermissions']['rules'],
	},
	allowExecutorManagement: true,
	policyRevision: 'executor-one',
} satisfies ExecutorScriptPolicySnapshot;

function open() {
	const onClose = vi.fn();
	const onCommitted = vi.fn();
	const view = render(ExecutorScriptPermissionsDialog, {
		evaluationAvailable: false, executorId, executorLabel: 'Synthetic executor', onClose, onCommitted, getFocusReturnTarget: () => null,
	});
	return { ...view, onClose, onCommitted };
}

beforeEach(() => {
	vi.clearAllMocks();
	vi.mocked(getExecutorScriptPolicy).mockResolvedValue(executor);
	vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(workspace);
	vi.mocked(setExecutorScriptPermissions).mockResolvedValue(executor);
});

it('displays saved Off and keeps the separate management grant while applying a CLI mode', async () => {
	const { onClose, onCommitted } = open();
	expect(await screen.findByText(/Python script execution is unavailable/)).toBeTruthy();
	const mode = await screen.findByRole<HTMLSelectElement>('combobox', { name: 'Mode' });
	expect(mode.value).toBe('off');
	const management = screen.getByRole<HTMLButtonElement>('switch', { name: 'Allow executor management via CLI' });
	expect(management.disabled).toBe(true);
	expect(management.getAttribute('aria-checked')).toBe('true');
	await fireEvent.change(mode, { target: { value: 'full' } });
	expect(management.disabled).toBe(false);
	expect(vi.mocked(setExecutorScriptPermissions)).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	expect(vi.mocked(setExecutorScriptPermissions)).toHaveBeenCalledExactlyOnceWith(executorId, {
		policyRevision: 'executor-one',
		scriptLimits: { allowWorkspaceReads: false },
		cliPermissions: { mode: 'full' },
		allowExecutorManagement: true,
	}, expect.any(AbortSignal));
	expect(onCommitted).toHaveBeenCalledOnce();
	await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
});

it('leaves the policy draft intact after CAS refusal and never reports a grant changed', async () => {
	vi.mocked(setExecutorScriptPermissions).mockRejectedValueOnce(new Error('Synthetic policy revision conflict'));
	const { onClose, onCommitted } = open();
	expect(await screen.findByText(/Python script execution is unavailable/)).toBeTruthy();
	const mode = await screen.findByRole<HTMLSelectElement>('combobox', { name: 'Mode' });
	await fireEvent.change(mode, { target: { value: 'global' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	expect((await screen.findByRole('alert')).textContent).toContain('Synthetic policy revision conflict');
	expect(mode.value).toBe('global');
	expect(onCommitted).not.toHaveBeenCalled();
	expect(onClose).not.toHaveBeenCalled();
});
