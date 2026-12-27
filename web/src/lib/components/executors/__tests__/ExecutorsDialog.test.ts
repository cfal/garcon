import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import * as api from '$lib/api/executors';
import { copyToClipboard } from '$lib/utils/clipboard';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';
import * as m from '$lib/paraglide/messages.js';
import type { BrowserExecutorConnection } from '$shared/executors';
import { activeAuthStore } from '$lib/components/auth/__tests__/auth-test-context';
import ExecutorsDialogTestHost from './ExecutorsDialogTestHost.svelte';

import * as policy from '$lib/api/script-permissions';
import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	cliPreset,
	type ExecutorScriptPolicySnapshot,
} from '$shared/script-permissions';
vi.mock('$lib/api/script-permissions', () => ({
	getWorkspaceScriptPolicy: vi.fn(),
	getExecutorScriptPolicy: vi.fn(),
	setWorkspaceScriptPermissions: vi.fn(),
	setExecutorScriptPermissions: vi.fn(),
}));
const workspace = {
	policyRevision: 'ws-1',
	localScript: { scope: 'this-executor', limit: 'privileged' },
	initialScript: { scope: 'this-executor', limit: 'privileged' },
	initialCli: { scope: 'this-executor', rules: cliPreset('off') },
} as const;
const readOnlyScript = { scope: 'this-executor', limit: 'read-only' } as const;
const worker: ExecutorScriptPolicySnapshot = {
	executorId: remoteExecutor.id,
	policyRevision: 'remote-1',
	script: workspace.initialScript,
	cliPermissions: { mode: 'off' },
	allowExecutorManagement: false,
	effectiveCliPermissions: { ...workspace.initialCli, allowsManagement: false },
};
vi.mock('$lib/api/executors', () => ({
	getExecutors: vi.fn(),
	createExecutor: vi.fn(),
	updateExecutor: vi.fn(),
	removeExecutor: vi.fn(),
	getExecutorConnection: vi.fn(),
}));
vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard: vi.fn(async () => true) }));

const canarySecret = 'A'.repeat(43);
const exportCommand = `garcon-cli --runtime controller executor connection ${remoteExecutor.id} --output /path/outside/your/projects/garcon-executor-${remoteExecutor.id}.url`;
const dialingConnection = {
	revision: 'dialing-revision',
	direction: 'executor-connects',
	noTls: false,
	allowUnverifiedTls: false,
} satisfies BrowserExecutorConnection;
const listeningConnection = {
	revision: 'listening-revision',
	direction: 'controller-connects',
	targetUrl: 'wss://worker.test/executor',
	noTls: false,
	allowUnverifiedTls: false,
} satisfies BrowserExecutorConnection;

async function openDialog(appShell = createAppShellStore(), auth = activeAuthStore()) {
	render(ExecutorsDialogTestHost, { appShell, auth });
	const opener = screen.getByRole('button', { name: 'Open executors' });
	opener.focus();
	await fireEvent.click(opener);
	await screen.findByText('Local');
	return opener;
}

function expectNoSecretRendered(): void {
	expect(document.body.innerHTML).not.toContain('#secret');
	expect(document.body.innerHTML).not.toContain(canarySecret);
	for (const input of document.querySelectorAll('input'))
		expect(input.value).not.toContain('#secret');
}

describe('ExecutorsDialog', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		vi.mocked(policy.getWorkspaceScriptPolicy).mockResolvedValue(workspace);
		vi.mocked(policy.getExecutorScriptPolicy).mockResolvedValue(worker);
		vi.mocked(policy.setExecutorScriptPermissions).mockResolvedValue(worker);
		vi.mocked(policy.setWorkspaceScriptPermissions).mockResolvedValue(workspace);
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor]);
		vi.mocked(api.createExecutor).mockImplementation(async () => {
			vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
			return { id: remoteExecutor.id, ...dialingConnection };
		});
		vi.mocked(api.getExecutorConnection).mockResolvedValue(dialingConnection);
	});

	it('creates a dialing executor, shows the private export command, and clears it on close', async () => {
		const opener = await openDialog();
		expect(screen.queryByRole('button', { name: 'Edit Local' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Add Executor' }));
		const label = screen.getByLabelText('Label');
		expect(screen.getByRole('button', { name: 'Add Executor' }).hasAttribute('disabled')).toBe(
			true,
		);
		expect(screen.queryByLabelText('Connection URL')).toBeNull();
		await fireEvent.input(label, { target: { value: 'Build Executor' } });
		await fireEvent.submit(label.closest('form')!);
		expect(await screen.findByText(exportCommand)).toBeTruthy();
		expect(api.createExecutor).toHaveBeenCalledWith({
			label: 'Build Executor',
			direction: 'executor-connects',
			noTls: false,
			allowUnverifiedTls: false,
		});
		expect(api.getExecutorConnection).not.toHaveBeenCalled();
		expect(screen.queryByLabelText('Connection URL')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Copy connection URL' })).toBeNull();
		expect(
			screen.getByText(/custom configuration directory, also pass it with --config-dir/),
		).toBeTruthy();
		expect(screen.getByText(/GARCON_CONTROLLER_URL read from that file/)).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Copy command' }));
		expect(copyToClipboard).toHaveBeenCalledWith(
			exportCommand,
			expect.any(HTMLElement),
			expect.any(Function),
		);
		expect(await screen.findByText('Copied')).toBeTruthy();
		expectNoSecretRendered();
		await fireEvent.keyDown(label, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(document.activeElement).toBe(opener);
		await fireEvent.click(opener);
		await fireEvent.click(await screen.findByRole('button', { name: 'Add Executor' }));
		expect((screen.getByLabelText('Label') as HTMLInputElement).value).toBe('');
		expect(screen.queryByText(exportCommand)).toBeNull();
	});

	it('shows bulk failure separately while the executor remains ready', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([
			localExecutor,
			{
				...remoteExecutor,
				bulk: {
					availability: 'reconnecting',
					lastError: { code: 'EXECUTOR_BULK_UNAVAILABLE', message: 'Synthetic bulk failure' },
				},
			},
		]);
		await openDialog();
		expect(await screen.findByText('Bulk connection: reconnecting')).toBeDefined();
		expect(screen.getByText('Ready · Executor connects to controller')).toBeDefined();
		expect(screen.getByText('Synthetic bulk failure')).toBeDefined();
		expect(screen.getAllByText(/Bulk connection:/)).toHaveLength(1);
	});

	it('accepts a pasted outbound descriptor, presents configuration errors inline and discards it when the session is lost', async () => {
		const auth = activeAuthStore();
		await openDialog(undefined, auth);
		await fireEvent.click(screen.getByRole('button', { name: 'Add Executor' }));
		await fireEvent.input(screen.getByLabelText('Label'), { target: { value: 'Worker' } });
		const direction = screen.getByLabelText('Connection direction') as HTMLSelectElement;
		direction.options[1].selected = true;
		const selectedOption = vi
			.spyOn(direction, 'querySelector')
			.mockReturnValueOnce(direction.options[1]);
		await fireEvent.change(direction);
		selectedOption.mockRestore();
		const url = screen.getByLabelText('Connection URL');
		expect(screen.getByRole('button', { name: 'Add Executor' }).hasAttribute('disabled')).toBe(
			true,
		);
		const descriptor = `ws://worker.test:19781/executor#secret=${canarySecret}`;
		await fireEvent.input(url, { target: { value: descriptor } });
		await fireEvent.click(screen.getByLabelText('Allow connection without TLS (ws://)'));
		expect(screen.getByText(/TLS is disabled/).classList.contains('text-destructive')).toBe(true);
		expect(url.getAttribute('aria-describedby')).toBe('executor-url-hint executor-tls-warning');
		vi.mocked(api.createExecutor).mockRejectedValueOnce(
			new ApiError(400, 'Invalid connection address', 'VALIDATION_FAILED'),
		);
		await fireEvent.submit(url.closest('form')!);
		expect((await screen.findByText('Invalid connection address')).getAttribute('role')).toBe(
			'alert',
		);
		expect(api.createExecutor).toHaveBeenCalledWith({
			label: 'Worker',
			direction: 'controller-connects',
			connectionUrl: descriptor,
			noTls: true,
			allowUnverifiedTls: false,
		});
		expect((url as HTMLInputElement).value).toBe(descriptor);
		auth.availability = 'reauth-required';
		await waitFor(() => expect((url as HTMLInputElement).value).toBe(''));
		expectNoSecretRendered();
	});

	it('shows a dialing executor without requesting or rendering its connection secret', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		await openDialog();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Worker' }));
		expect(await screen.findByText(exportCommand)).toBeTruthy();
		expect(screen.getByText(m.executors_export_save_first())).toBeTruthy();
		expect(api.getExecutorConnection).toHaveBeenCalledWith(remoteExecutor.id);
		expect(screen.queryByLabelText('Connection URL')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Copy connection URL' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Reveal URL' })).toBeNull();
		expectNoSecretRendered();
		await fireEvent.click(screen.getByRole('button', { name: 'Back to executors' }));
		expect(screen.queryByText(exportCommand)).toBeNull();
	});

	it.each([
		['noTls false, whose exported URL may still be ws:// from an HTTP controller base', false],
		['noTls true', true],
	])(
		'gives identical scheme-neutral start instructions for a dialing executor saved with %s',
		async (_case, noTls) => {
			vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
			vi.mocked(api.getExecutorConnection).mockResolvedValue({ ...dialingConnection, noTls });
			await openDialog();
			await fireEvent.click(screen.getByRole('button', { name: 'Edit Worker' }));
			const instructions = await screen.findByText(/GARCON_CONTROLLER_URL read from that file/);
			expect(instructions.textContent?.trim()).toBe(m.executors_export_start());
			expect(instructions.textContent).toContain(
				'Pass --no-tls only when that URL starts with ws://; never pass it with a wss:// URL.',
			);
			expect(screen.queryByText(/The URL starts with wss:\/\//)).toBeNull();
			await fireEvent.click(screen.getByLabelText('Allow connection without TLS (ws://)'));
			expect(
				screen.getByText(/GARCON_CONTROLLER_URL read from that file/).textContent?.trim(),
			).toBe(m.executors_export_start());
			expectNoSecretRendered();
		},
	);

	it('shows the saved listener address and keeps its credential unless a full URL is pasted', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([
			localExecutor,
			{ ...remoteExecutor, direction: 'controller-connects' },
		]);
		vi.mocked(api.getExecutorConnection).mockResolvedValue(listeningConnection);
		vi.mocked(api.updateExecutor).mockResolvedValue([localExecutor, remoteExecutor]);
		await openDialog();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Worker' }));
		expect(await screen.findByText(listeningConnection.targetUrl)).toBeTruthy();
		const url = screen.getByLabelText('Replacement connection URL') as HTMLInputElement;
		expect(url.value).toBe('');
		expect(url.required).toBe(false);
		expect(
			screen.getByText(/paste the full connection URL printed by garcon-executor connection-url/),
		).toBeTruthy();
		expect(screen.queryByText(exportCommand)).toBeNull();
		expectNoSecretRendered();
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Save' }).hasAttribute('disabled')).toBe(false),
		);
		await fireEvent.submit(url.closest('form')!);
		await waitFor(() =>
			expect(api.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, { label: 'Worker' }),
		);
		await fireEvent.input(url, {
			target: { value: `wss://replacement.test/executor#secret=${canarySecret}` },
		});
		vi.mocked(api.getExecutorConnection).mockResolvedValue({
			...listeningConnection,
			targetUrl: 'wss://replacement.test/executor',
		});
		await fireEvent.submit(url.closest('form')!);
		await waitFor(() =>
			expect(api.updateExecutor).toHaveBeenLastCalledWith(remoteExecutor.id, {
				label: 'Worker',
				connection: {
					direction: 'controller-connects',
					connectionUrl: `wss://replacement.test/executor#secret=${canarySecret}`,
					noTls: false,
					allowUnverifiedTls: false,
					expectedRevision: listeningConnection.revision,
				},
			}),
		);
		await waitFor(() => expect(url.value).toBe(''));
		expect(await screen.findByText('wss://replacement.test/executor')).toBeTruthy();
		expectNoSecretRendered();
	});

	it('edits offline rules and independent scopes in one write, preserving the draft on failure', async () => {
		const label = 'Offline-' + 'worker'.repeat(12);
		vi.mocked(api.getExecutors).mockResolvedValue([
			localExecutor,
			{ ...remoteExecutor, label, availability: 'offline', instanceId: null },
		]);
		await openDialog();
		expect(await screen.findByText(label)).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: `Permissions for ${label}` }));
		expect(screen.getByRole('heading', { name: label })).toBeTruthy();
		const [script, cli] = await screen.findAllByLabelText('Preset');
		expect((script as HTMLSelectElement).value).toBe('privileged');
		await fireEvent.change(script, { target: { value: 'standard' } });
		await fireEvent.change(cli, { target: { value: 'read-only' } });
		await fireEvent.click(screen.getAllByLabelText(/Direct access to other executors/)[0]);
		await fireEvent.click(screen.getAllByLabelText(/All executors with shared search/)[1]);
		const scriptSection = script.closest('section')!;
		expect(
			screen.getByText(
				'Allow works in every turn, Ask needs you and is refused when nobody can answer, Deny never works.',
			),
		).toBeTruthy();
		expect(screen.queryByLabelText('Get chat ID')).toBeNull();
		expect(within(scriptSection).getAllByRole('combobox').slice(1)).toHaveLength(
			SCRIPT_PERMISSION_KEYS.length,
		);
		const startChild = within(scriptSection).getByLabelText(
			'Start, resume and stop child chats',
		) as HTMLSelectElement;
		expect(Array.from(startChild.options).map((option) => option.value)).toEqual([
			'allow',
			'ask',
			'deny',
		]);
		expect(startChild.value).toBe('ask');
		await fireEvent.change(startChild, { target: { value: 'deny' } });
		expect((script as HTMLSelectElement).value).toBe('custom');
		expect(policy.setExecutorScriptPermissions).not.toHaveBeenCalled();
		vi.mocked(policy.setExecutorScriptPermissions).mockRejectedValueOnce(
			new Error('Revision conflict'),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect((await screen.findByRole('alert')).textContent).toContain('Revision conflict');
		expect(policy.setExecutorScriptPermissions).toHaveBeenCalledExactlyOnceWith(
			remoteExecutor.id,
			{
				policyRevision: 'remote-1',
				script: {
					scope: 'direct',
					limit: { rules: { ...scriptPreset('standard'), run_child_chats: 'deny' } },
				},
				cliPermissions: {
					mode: 'custom',
					scope: 'all-executors',
					rules: { ...cliPreset('read-only'), workspace_read: 'allow' },
				},
				allowExecutorManagement: false,
			},
			expect.any(AbortSignal),
		);
		expect(
			(screen.getByLabelText('Start, resume and stop child chats') as HTMLSelectElement).value,
		).toBe('deny');
	});
	it('keeps Script rule edits independent of CLI scope and prerequisite changes', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		vi.mocked(policy.getExecutorScriptPolicy).mockResolvedValue({
			...worker,
			script: readOnlyScript,
		});
		await openDialog();
		await fireEvent.click(await screen.findByRole('button', { name: 'Permissions for Worker' }));
		const [scriptPreset, cliPreset] = await screen.findAllByLabelText('Preset');
		const script = within(scriptPreset.closest('section')!);
		const cli = within(cliPreset.closest('section')!);
		expect(
			script.getAllByRole('heading', { level: 5 }).map((heading) => heading.textContent),
		).toEqual(['Child chats', 'Any chat', 'This chat', 'Workflows', 'Tickets']);
		await fireEvent.change(cliPreset, { target: { value: 'admin' } });
		expect(cli.getAllByText('Out of scope')).toHaveLength(2);
		expect(cli.queryByLabelText('Read schedules')).toBeNull();
		expect(script.queryByText('Out of scope')).toBeNull();
		const schedules = script.getByLabelText(
			'Create, change and delete schedules in this chat',
		) as HTMLSelectElement;
		expect(schedules.value).toBe('deny');
		await fireEvent.change(schedules, { target: { value: 'allow' } });
		expect(schedules.value).toBe('allow');
		expect((scriptPreset as HTMLSelectElement).value).toBe('custom');
		await fireEvent.click(script.getByLabelText(/All executors with shared search/));
		expect(script.queryByText('Out of scope')).toBeNull();
		expect(schedules.value).toBe('allow');
		expect(cli.getAllByText('Out of scope')).toHaveLength(2);
		await fireEvent.click(cli.getByLabelText(/All executors with shared search/));
		const write = () => cli.getByLabelText('Manage schedules') as HTMLSelectElement;
		expect(write().value).toBe('allow');
		await fireEvent.change(write(), { target: { value: 'deny' } });
		await fireEvent.change(cli.getByLabelText('Read transcripts'), { target: { value: 'deny' } });
		expect(cli.getAllByText('Unavailable')).toHaveLength(2);
		expect(cli.getByText(/Reading schedules also requires/)).toBeTruthy();
		await fireEvent.change(cli.getByLabelText('Read transcripts'), { target: { value: 'allow' } });
		expect(write().value).toBe('deny');
		for (const key of ['Start and resume chats', 'Read schedules']) {
			await fireEvent.change(cli.getByLabelText(key), { target: { value: 'deny' } });
			expect(cli.getByText('Unavailable')).toBeTruthy();
			expect(cli.getByText(/Managing schedules also requires/)).toBeTruthy();
			await fireEvent.change(cli.getByLabelText(key), { target: { value: 'allow' } });
			expect(write().value).toBe('deny');
		}
		await fireEvent.click(cli.getByLabelText(/Direct access to other executors/));
		expect(cli.getAllByText('Out of scope')).toHaveLength(2);
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(policy.setExecutorScriptPermissions).toHaveBeenCalledWith(
			remoteExecutor.id,
			expect.objectContaining({
				script: expect.objectContaining({
					limit: expect.objectContaining({
						rules: expect.objectContaining({ schedules: 'allow' }),
					}),
				}),
				cliPermissions: expect.objectContaining({
					scope: 'all-executors',
					rules: expect.objectContaining({
						read_schedules: 'allow',
						write_schedules: 'deny',
						workspace_read: 'deny',
					}),
				}),
			}),
			expect.any(AbortSignal),
		);
	});
	it('discloses dormant administration and lets the operator revoke it before enabling CLI', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		vi.mocked(policy.getExecutorScriptPolicy).mockResolvedValue({
			...worker,
			allowExecutorManagement: true,
		});
		await openDialog();
		await fireEvent.click(await screen.findByRole('button', { name: 'Permissions for Worker' }));
		const [, preset] = await screen.findAllByLabelText('Preset');
		const management = screen.getByRole('checkbox', {
			name: 'Allow executor administration',
		}) as HTMLInputElement;
		expect(management.disabled).toBe(true);
		expect(management.checked).toBe(false);
		expect(screen.getByText(/saved grant will take effect/)).toBeTruthy();
		await fireEvent.change(preset, { target: { value: 'read-only' } });
		expect(management.checked).toBe(true);
		expect(screen.getByText(/can administer other executors/)).toBeTruthy();
		await fireEvent.change(preset, { target: { value: 'off' } });
		expect(management.disabled).toBe(true);
		expect(management.checked).toBe(false);
		await fireEvent.click(screen.getByRole('button', { name: 'Remove grant' }));
		await fireEvent.change(preset, { target: { value: 'admin' } });
		expect(management.checked).toBe(false);
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(policy.setExecutorScriptPermissions).toHaveBeenCalledWith(
			remoteExecutor.id,
			expect.objectContaining({ allowExecutorManagement: false }),
			expect.any(AbortSignal),
		);
	});
	it('lists Privileged above Standard for Script and between Read-only and Admin for CLI', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		await openDialog();
		expect(await screen.findByText('CLI rules · Off')).toBeTruthy();
		await waitFor(() => expect(screen.getAllByText('Script rules · Privileged')).toHaveLength(2));
		await fireEvent.click(await screen.findByRole('button', { name: 'Permissions for Worker' }));
		const [script, cli] = await screen.findAllByLabelText('Preset');
		const options = (select: HTMLElement) =>
			Array.from((select as HTMLSelectElement).options).map((option) => option.textContent);
		expect(options(script)).toEqual(['Off', 'Read-only', 'Standard', 'Privileged', 'Custom']);
		expect(options(cli)).toEqual(['Off', 'Read-only', 'Privileged', 'Admin', 'Custom']);
	});
	it('clears a saved administration grant when CLI Privileged is selected', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		vi.mocked(policy.getExecutorScriptPolicy).mockResolvedValue({
			...worker,
			cliPermissions: { mode: 'custom', scope: 'this-executor', rules: cliPreset('admin') },
			effectiveCliPermissions: {
				rules: cliPreset('admin'),
				scope: 'this-executor',
				allowsManagement: true,
			},
			allowExecutorManagement: true,
		});
		await openDialog();
		await fireEvent.click(await screen.findByRole('button', { name: 'Permissions for Worker' }));
		const [, preset] = await screen.findAllByLabelText('Preset');
		const cli = within(preset.closest('section')!);
		const management = screen.getByRole('checkbox', {
			name: 'Allow executor administration',
		}) as HTMLInputElement;
		expect((preset as HTMLSelectElement).value).toBe('admin');
		expect(management.checked).toBe(true);
		expect(screen.getByText(/can administer other executors/)).toBeTruthy();
		await fireEvent.change(preset, { target: { value: 'privileged' } });
		expect((preset as HTMLSelectElement).value).toBe('privileged');
		expect(management.checked).toBe(false);
		expect((cli.getByLabelText('Workspace maintenance') as HTMLSelectElement).value).toBe('deny');
		expect((cli.getByLabelText('Start and resume chats') as HTMLSelectElement).value).toBe('allow');
		expect(screen.queryByText(/can administer other executors/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(policy.setExecutorScriptPermissions).toHaveBeenCalledExactlyOnceWith(
			remoteExecutor.id,
			{
				policyRevision: 'remote-1',
				script: workspace.initialScript,
				cliPermissions: {
					mode: 'custom',
					scope: 'this-executor',
					rules: cliPreset('privileged'),
				},
				allowExecutorManagement: false,
			},
			expect.any(AbortSignal),
		);
	});
	it('shows Custom for Privileged rules with a saved grant and demotes Privileged when one returns', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		vi.mocked(policy.getExecutorScriptPolicy).mockResolvedValue({
			...worker,
			cliPermissions: { mode: 'custom', scope: 'this-executor', rules: cliPreset('privileged') },
			effectiveCliPermissions: {
				rules: cliPreset('privileged'),
				scope: 'this-executor',
				allowsManagement: true,
			},
			allowExecutorManagement: true,
		});
		await openDialog();
		expect(await screen.findByText('CLI rules · Custom')).toBeTruthy();
		await fireEvent.click(await screen.findByRole('button', { name: 'Permissions for Worker' }));
		const [, preset] = await screen.findAllByLabelText('Preset');
		const management = screen.getByRole('checkbox', {
			name: 'Allow executor administration',
		}) as HTMLInputElement;
		expect((preset as HTMLSelectElement).value).toBe('custom');
		expect(management.checked).toBe(true);
		await fireEvent.click(management);
		expect(management.checked).toBe(false);
		expect((preset as HTMLSelectElement).value).toBe('privileged');
		await fireEvent.click(management);
		expect(management.checked).toBe(true);
		expect((preset as HTMLSelectElement).value).toBe('custom');
		expect(policy.setExecutorScriptPermissions).not.toHaveBeenCalled();
	});
	it('uses touch-sized native selects for both presets and their rules', async () => {
		await openDialog();
		await fireEvent.click(screen.getByRole('button', { name: 'Defaults' }));
		const presets = await screen.findAllByLabelText('Preset');
		expect(presets).toHaveLength(2);
		for (const preset of presets) {
			const controls = within(preset.closest('section')!).getAllByRole('combobox');
			expect(controls.length).toBeGreaterThan(1);
			for (const control of controls)
				expect(control.classList.contains('select-native')).toBe(true);
		}
	});
	it('preserves the pending executor name when initial rules are saved', async () => {
		await openDialog();
		await fireEvent.click(screen.getByRole('button', { name: 'Add Executor' }));
		await fireEvent.input(screen.getByLabelText('Label'), { target: { value: 'Draft name' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit defaults' }));
		const [script] = await screen.findAllByLabelText('Preset');
		expect((script as HTMLSelectElement).value).toBe('privileged');
		await fireEvent.change(script, { target: { value: 'off' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(((await screen.findByLabelText('Label')) as HTMLInputElement).value).toBe('Draft name');
		expect(policy.setWorkspaceScriptPermissions).toHaveBeenCalledExactlyOnceWith(
			{ ...workspace, initialScript: { scope: 'this-executor', limit: 'off' } },
			expect.any(AbortSignal),
		);
	});
	it('blocks saving a missing target and never falls back to Local', async () => {
		const shell = createAppShellStore();
		await openDialog(shell);
		shell.openSettings('executors', { section: 'executors', executorId: remoteExecutor.id });
		expect(
			await screen.findByText('This executor is no longer listed. Reload executors before saving.'),
		).toBeTruthy();
		expect((await screen.findByRole('button', { name: 'Save' })).hasAttribute('disabled')).toBe(
			true,
		);
		expect(policy.setWorkspaceScriptPermissions).not.toHaveBeenCalled();
		expect(policy.setExecutorScriptPermissions).not.toHaveBeenCalled();
	});
	it('keeps a dirty draft when a navigation request is cancelled', async () => {
		const shell = createAppShellStore();
		await openDialog(shell);
		shell.openSettings('executors', { section: 'executors', executorId: 'local' });
		const preset = await screen.findByLabelText('Preset');
		expect(document.activeElement).toBe(screen.getByRole('heading', { name: 'Local' }));
		expect((preset as HTMLSelectElement).value).toBe('privileged');
		await fireEvent.change(preset, { target: { value: 'standard' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Back to executors' }));
		expect(shell.pendingSettingsDiscard).not.toBeNull();
		shell.cancelSettingsDiscard(shell.pendingSettingsDiscard!.id);
		expect((screen.getByLabelText('Preset') as HTMLSelectElement).value).toBe('standard');
		expect(policy.setWorkspaceScriptPermissions).not.toHaveBeenCalled();
	});
	it('ignores a late response after returning to Local', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		await openDialog();
		await screen.findByText('CLI · Controller');
		const pending = Promise.withResolvers<ExecutorScriptPolicySnapshot>();
		vi.mocked(policy.getExecutorScriptPolicy).mockReturnValueOnce(pending.promise);
		await fireEvent.click(await screen.findByRole('button', { name: 'Permissions for Worker' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Back to executors' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Permissions for Local' }));
		await screen.findByText(
			'The Local CLI uses controller permissions. A remote CLI can access Local chats if its executor’s CLI rules and scope allow it.',
		);
		pending.resolve(worker);
		await pending.promise;
		expect(screen.getAllByLabelText('Preset')).toHaveLength(1);
		expect((screen.getByLabelText('Preset') as HTMLSelectElement).value).toBe('privileged');
	});
	it('confirms deletion without saving edits, retains conflicts, then returns to the executor list', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		vi.mocked(api.removeExecutor).mockRejectedValueOnce(
			new Error("Stop or finish this executor's active work before changing its connection."),
		);
		vi.mocked(api.removeExecutor).mockResolvedValueOnce([localExecutor]);
		await openDialog();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Worker' }));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Delete executor' }).hasAttribute('disabled')).toBe(
				false,
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Delete executor' }));
		expect(screen.getByText(/Chats and saved settings will remain/)).toBeDefined();
		expect(screen.queryByRole('button', { name: 'Save' })).toBeNull();
		await fireEvent.submit(screen.getByLabelText('Label').closest('form')!);
		expect(api.updateExecutor).not.toHaveBeenCalled();
		expect(api.removeExecutor).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(screen.queryByText(/Chats and saved settings will remain/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Delete executor' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Delete Executor' }));
		expect((await screen.findByRole('alert')).textContent).toContain('Stop or finish');
		await fireEvent.click(screen.getByRole('button', { name: 'Delete Executor' }));
		await waitFor(() => expect(screen.queryByLabelText('Label')).toBeNull());
		expect(api.removeExecutor).toHaveBeenLastCalledWith(remoteExecutor.id);
		expect(screen.queryByRole('button', { name: 'Edit Worker' })).toBeNull();
		expect(screen.getByText('Local')).toBeDefined();
	});

	it('blocks every save path until a failed connection load is retried successfully', async () => {
		const secondExecutor = {
			...remoteExecutor,
			id: '33333333-3333-4333-8333-333333333333',
			label: 'Second worker',
		};
		vi.mocked(api.getExecutors).mockResolvedValue([
			localExecutor,
			{ ...remoteExecutor, direction: 'controller-connects' },
			secondExecutor,
		]);
		vi.mocked(api.getExecutorConnection).mockResolvedValueOnce({
			...listeningConnection,
			allowUnverifiedTls: true,
		});
		vi.mocked(api.getExecutorConnection).mockRejectedValueOnce(
			new Error('Synthetic metadata failure'),
		);
		vi.mocked(api.updateExecutor).mockResolvedValue([
			localExecutor,
			remoteExecutor,
			secondExecutor,
		]);
		await openDialog();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Worker' }));
		expect(
			((await screen.findByLabelText('Allow unverified TLS certificates')) as HTMLInputElement)
				.checked,
		).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Back to executors' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Second worker' }));
		expect(
			await screen.findByText(/Unable to load this executor's connection settings/),
		).toBeTruthy();
		expect(screen.getByText('Synthetic metadata failure')).toBeTruthy();
		const label = screen.getByLabelText('Label');
		await fireEvent.input(label, { target: { value: 'Renamed second worker' } });
		expect(screen.getByRole('button', { name: 'Save' }).hasAttribute('disabled')).toBe(true);
		await fireEvent.submit(label.closest('form')!);
		expect(api.updateExecutor).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
		await waitFor(() =>
			expect(screen.getByRole('button', { name: 'Save' }).hasAttribute('disabled')).toBe(false),
		);
		expect(api.getExecutorConnection).toHaveBeenLastCalledWith(secondExecutor.id);
		expect(screen.queryByText(/Unable to load this executor's connection settings/)).toBeNull();
		expect((screen.getByLabelText('Label') as HTMLInputElement).value).toBe(
			'Renamed second worker',
		);
		await fireEvent.submit(label.closest('form')!);
		await waitFor(() => expect(api.updateExecutor).toHaveBeenCalledOnce());
		expect(api.updateExecutor).toHaveBeenLastCalledWith(secondExecutor.id, {
			label: 'Renamed second worker',
		});
	});

	it('defaults to certificate verification and saves an explicit outbound opt-out', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([
			localExecutor,
			{ ...remoteExecutor, direction: 'controller-connects' },
		]);
		vi.mocked(api.getExecutorConnection).mockResolvedValue(listeningConnection);
		vi.mocked(api.updateExecutor).mockResolvedValue([localExecutor, remoteExecutor]);
		await openDialog();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Worker' }));
		await screen.findByText(listeningConnection.targetUrl);
		const optOut = screen.getByLabelText('Allow unverified TLS certificates') as HTMLInputElement;
		expect(optOut.checked).toBe(false);
		await fireEvent.click(optOut);
		expect(screen.getByText(/TLS certificate verification is disabled/).textContent).toContain(
			'Noise still authenticates',
		);
		await fireEvent.submit(optOut.closest('form')!);
		await waitFor(() =>
			expect(api.updateExecutor).toHaveBeenCalledWith(remoteExecutor.id, {
				label: 'Worker',
				connection: {
					direction: 'controller-connects',
					noTls: false,
					allowUnverifiedTls: true,
					expectedRevision: listeningConnection.revision,
				},
			}),
		);
	});
	it('shows Off for an Off limit and stores a picked preset by name with scope kept', async () => {
		vi.mocked(api.getExecutors).mockResolvedValue([localExecutor, remoteExecutor]);
		vi.mocked(policy.getExecutorScriptPolicy).mockResolvedValue({
			...worker,
			script: { scope: 'direct', limit: 'off' },
		});
		await openDialog();
		await waitFor(() => expect(screen.getAllByText('Script rules · Off')).toHaveLength(1));
		await fireEvent.click(await screen.findByRole('button', { name: 'Permissions for Worker' }));
		const [script] = (await screen.findAllByLabelText('Preset')) as HTMLSelectElement[];
		expect(script.value).toBe('off');
		await fireEvent.change(script, { target: { value: 'read-only' } });
		expect(script.value).toBe('read-only');
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(policy.setExecutorScriptPermissions).toHaveBeenCalledWith(
			remoteExecutor.id,
			expect.objectContaining({ script: { scope: 'direct', limit: 'read-only' } }),
			expect.any(AbortSignal),
		);
	});

	it('opens Local Script rules focused on a rule from settings search', async () => {
		const shell = createAppShellStore();
		await openDialog(shell);
		shell.openSettings('executors', { section: 'scripts', ruleKey: 'read_chats' });
		const select = (await screen.findByLabelText('Read and search chats')) as HTMLSelectElement;
		await waitFor(() => expect(document.activeElement).toBe(select));
		expect(select.value).toBe('allow');
		expect(shell.permissionsDraftDirty).toBe(false);
	});
});
