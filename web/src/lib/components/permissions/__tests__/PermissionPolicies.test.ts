import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import { SCRIPT_PERMISSION_KEYS, type CliDefaults, type EffectiveScriptPolicy, type ScriptPermissions } from '$shared/script-permissions';
import CliPermissionsDialog from '../CliPermissionsDialog.svelte';
import CliDefaultsEditor from '../CliDefaultsEditor.svelte';
import ScriptPermissionsDialog from '../ScriptPermissionsDialog.svelte';
import ScriptDefaultsEditor from '../ScriptDefaultsEditor.svelte';

const workspaceRules = [
	'list_chats', 'search_transcripts', 'read_chat', 'read_chat_details', 'add_row_other', 'chat_status',
	'discover_agents', 'manage_chats', 'read_schedules', 'manage_schedules', 'export_chat', 'fork_chat',
];

function effectivePolicy(locked: boolean, saved: ScriptPermissions = { mode: 'global' }): EffectiveScriptPolicy {
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => {
		const globalValue = SCRIPT_PERMISSION_BUILT_INS[key];
		const constraint = locked && workspaceRules.includes(key)
			? 'executor-limit' : undefined;
		const override = saved.rules?.[key];
		const value = constraint || saved.mode === 'off' ? 'deny'
			: saved.mode === 'bypass' && globalValue === 'ask' ? 'allow'
				: override && override !== 'global' ? override : globalValue;
		return [key, { value, globalValue, constraint }];
	})) as EffectiveScriptPolicy;
}

const cliDefaults: CliDefaults = {
	scope: 'all-executors',
	rules: {
		chat_metadata: 'allow',
		transcripts: 'deny',
		workspace_read: 'deny',
		execution: 'allow',
		control: 'deny',
		provider_permissions: 'deny',
		read_schedules: 'deny',
		write_schedules: 'deny',
		read_tickets: 'deny',
		write_tickets: 'allow',
		maintenance: 'deny',
	},
};

const dialogCallbacks = () => ({
	onSave: vi.fn().mockResolvedValue(undefined),
	onClose: vi.fn(),
	getFocusReturnTarget: () => null,
});

function select(name: string): HTMLSelectElement {
	return screen.getByRole('combobox', { name }) as HTMLSelectElement;
}

describe('ScriptPermissionsDialog', () => {
	it('saves independent direct family permissions under a workspace read limit', async () => {
		const callbacks = dialogCallbacks();
		render(ScriptPermissionsDialog, {
			...callbacks,
			chatTitle: 'Synthetic chat',
			saved: { mode: 'custom' },
			effective: effectivePolicy(true),
		});
		await fireEvent.change(select('Reply to the direct parent'), { target: { value: 'ask' } });
		await fireEvent.change(select('Watch and read direct child turns'), { target: { value: 'deny' } });
		await fireEvent.change(select('Retire and archive direct children'), { target: { value: 'allow' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: { reply_parent: 'ask', watch_turns: 'deny', retire_child: 'allow' } },
			expect.any(AbortSignal), undefined,
		);
	});

	it('allows approval for rows in this chat while the executor blocks workspace operations', async () => {
		const callbacks = dialogCallbacks();
		render(ScriptPermissionsDialog, {
			...callbacks,
			chatTitle: 'Synthetic chat',
			saved: { mode: 'custom' },
			effective: effectivePolicy(true),
		});
		const workspace = within(screen.getByRole('region', { name: 'Workspace' }));
		const controls = workspace.getAllByRole('combobox');
		expect(controls).toHaveLength(workspaceRules.length);
		for (const control of controls) {
			expect((control as HTMLSelectElement).disabled).toBe(true);
		}
		const row = select('Add a row to this chat');
		expect(row.disabled).toBe(false);
		expect(within(row).getByRole('option', { name: 'Ask' })).toBeTruthy();
		await fireEvent.change(row, { target: { value: 'ask' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: { add_row: 'ask' } }, expect.any(AbortSignal), undefined,
		);
	});

	it('keeps custom rules editable when the master switch disables scripts and chat ID discovery', () => {
		const effective = effectivePolicy(false);
		for (const key of SCRIPT_PERMISSION_KEYS) {
			effective[key] = { ...effective[key], value: 'deny', constraint: 'workspace-disabled' };
		}
		render(ScriptPermissionsDialog, {
			...dialogCallbacks(),
			chatTitle: 'Synthetic chat',
			saved: { mode: 'custom' },
			effective,
		});
		expect(screen.getByText(/neither scripts nor chat ID discovery can run/)).toBeTruthy();
		expect(screen.queryByText(/only chat ID discovery can take effect/)).toBeNull();
		expect(select("Get this chat's ID").disabled).toBe(false);
		expect(select('Start chat').disabled).toBe(false);
	});

	it.each([
		{ inherited: 'deny', override: 'allow' },
		{ inherited: 'allow', override: 'deny' },
	] as const)('previews chat ID from Global $inherited to Custom $override while scripts are off', async ({ inherited, override }) => {
		const callbacks = dialogCallbacks();
		const effective = effectivePolicy(false);
		effective.chat_id = { value: inherited, globalValue: inherited };
		for (const key of SCRIPT_PERMISSION_KEYS) {
			if (key !== 'chat_id') effective[key] = { ...effective[key], value: 'deny', constraint: 'workspace-disabled' };
		}
		render(ScriptPermissionsDialog, {
			...callbacks,
			chatTitle: 'Synthetic chat',
			saved: { mode: 'global' },
			effective,
		});
		expect(screen.getByText(/only chat ID discovery can take effect/)).toBeTruthy();
		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		expect(select('Start chat').disabled).toBe(false);
		await fireEvent.change(select('Start chat'), { target: { value: 'allow' } });
		const name = "Get this chat's ID";
		const discovery = select(name);
		expect(discovery.disabled).toBe(false);
		expect(discovery.value).toBe('global');
		function expectPreview(value: 'allow' | 'deny') {
			const description = value === 'allow' ? 'Effective: Allow' : 'Effective: Deny';
			expect(screen.getByRole('combobox', { name, description })).toBe(discovery);
			expect(screen.getAllByText('Effective: Deny')).toHaveLength(
				value === 'allow' ? SCRIPT_PERMISSION_KEYS.length - 1 : SCRIPT_PERMISSION_KEYS.length,
			);
		}
		expectPreview(inherited);
		await fireEvent.change(discovery, { target: { value: override } });
		expectPreview(override);
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: { start_chat: 'allow', chat_id: override } },
			expect.any(AbortSignal),
			undefined,
		);
	});

	it('reflects the workspace master switch turning off while the dialog stays open', async () => {
		const callbacks = dialogCallbacks();
		const props = {
			...callbacks,
			chatTitle: 'Synthetic chat',
			saved: { mode: 'custom' as const, rules: { start_chat: 'ask' as const } },
			effective: effectivePolicy(true),
		};
		const { rerender } = render(ScriptPermissionsDialog, props);
		expect(screen.queryByText(/neither scripts nor chat ID discovery can run/)).toBeNull();
		await fireEvent.change(select('Start chat'), { target: { value: 'allow' } });
		const disabled = effectivePolicy(false);
		for (const key of SCRIPT_PERMISSION_KEYS) {
			disabled[key] = { ...disabled[key], value: 'deny', constraint: 'workspace-disabled' };
		}
		await rerender({ ...props, effective: disabled });
		expect(screen.getByText(/neither scripts nor chat ID discovery can run/)).toBeTruthy();
		expect(select('Start chat').disabled).toBe(false);
		expect(select('Start chat').value).toBe('allow');
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: { start_chat: 'allow' } },
			expect.any(AbortSignal),
			undefined,
		);
	});

	it('does not resubmit an edited policy against a refreshed revision', async () => {
		const callbacks = dialogCallbacks();
		const { rerender } = render(ScriptPermissionsDialog, {
			...callbacks,
			saved: { mode: 'global' },
			effective: effectivePolicy(false),
			policyRevision: 'one',
			chatTitle: 'Synthetic chat',
		});
		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		const save = screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		await rerender({ policyRevision: 'two', saved: { mode: 'off' } });
		expect(screen.getByRole('status').textContent).toContain('The chat changed');
		expect(select('Mode').value).toBe('custom');
		expect(save.disabled).toBe(true);
		await fireEvent.submit(save.form!);
		expect(callbacks.onSave).not.toHaveBeenCalled();
	});

	it('keeps Custom edits across mode previews, without removing a locked saved override', async () => {
		const callbacks = dialogCallbacks();
		render(ScriptPermissionsDialog, {
			...callbacks,
			chatTitle: 'Synthetic parent chat',
			saved: { mode: 'custom', rules: { read_chat: 'ask' } },
			effective: effectivePolicy(true, { mode: 'custom', rules: { read_chat: 'ask' } }),
		});
		expect(select('Read chat').disabled).toBe(true);
		expect(select('Read chat').value).toBe('ask');
		expect(within(select('Get this chat\'s ID')).queryByRole('option', { name: 'Ask' })).toBeNull();
		await fireEvent.change(select('Start chat'), { target: { value: 'deny' } });
		await fireEvent.change(select('Mode'), { target: { value: 'bypass' } });

		expect(screen.getAllByRole('combobox')).toHaveLength(1);
		const delegation = within(screen.getByRole('region', { name: 'Delegation' }));
		expect(delegation.queryByText('Ask')).toBeNull();
		const workspace = within(screen.getByRole('region', { name: 'Workspace' }));
		expect(workspace.getAllByText('Deny')).toHaveLength(workspaceRules.length);
		expect(callbacks.onSave).not.toHaveBeenCalled();

		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		expect(select('Start chat').value).toBe('deny');
		expect(select('Read chat').value).toBe('ask');
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: { read_chat: 'ask', start_chat: 'deny' } },
			expect.any(AbortSignal),
			undefined,
		);
	});

	it('starts a new Custom draft with inherited choices, not the Bypass preview', async () => {
		const callbacks = dialogCallbacks();
		render(ScriptPermissionsDialog, {
			...callbacks,
			saved: { mode: 'bypass' },
			effective: effectivePolicy(false, { mode: 'bypass' }),
			chatTitle: 'Synthetic chat',
		});
		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		expect(select('Delete direct child chat').value).toBe('global');
		expect(within(select('Delete direct child chat')).getByRole('option', { name: 'Global (Ask)' })).toBeTruthy();
		expect(select('Read chat').disabled).toBe(false);
		expect(within(select('Read chat')).getByRole('option', { name: 'Global (Deny)' })).toBeTruthy();
		expect(within(select('Read chat')).getByRole('option', { name: 'Ask' })).toBeTruthy();
		await fireEvent.change(select('Mode'), { target: { value: 'off' } });
		const wrapper = within(screen.getByRole('region', { name: 'This chat' }));
		expect(wrapper.getAllByText('Deny')).toHaveLength(3);
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith({ mode: 'off' }, expect.any(AbortSignal), undefined);
	});
});

describe('CliPermissionsDialog', () => {
	it('previews Global and Full, then saves a narrow read-only Custom preset', async () => {
		const callbacks = dialogCallbacks();
		render(CliPermissionsDialog, {
			...callbacks,
			executorLabel: 'Fixture worker',
			saved: { mode: 'global' },
			defaults: cliDefaults,
		});
		expect(screen.getAllByRole('combobox')).toHaveLength(1);
		expect(screen.getByText('All executors')).toBeTruthy();
		const execution = within(screen.getByRole('region', { name: 'Execution' }));
		expect(execution.getAllByText('Deny')).toHaveLength(2);

		await fireEvent.change(select('Mode'), { target: { value: 'full' } });
		expect(execution.getAllByText('Allow')).toHaveLength(3);
		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		expect(select('Execution scope').value).toBe('this-executor');
		expect(within(select('Start and resume')).queryByRole('option', { name: 'Ask' })).toBeNull();
		await fireEvent.change(select('Execution scope'), { target: { value: 'all-executors' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Use read-only rules' }));
		expect(select('Start and resume').value).toBe('deny');
		expect(select('Write tickets').value).toBe('deny');
		expect(select('Workspace-wide reads').value).toBe('deny');
		expect(select('Execution scope').value).toBe('this-executor');
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				mode: 'custom',
				scope: 'this-executor',
				rules: expect.objectContaining({
					chat_metadata: 'allow',
					transcripts: 'allow',
					execution: 'deny',
					write_tickets: 'deny',
					workspace_read: 'deny',
				}),
			}),
			expect.any(AbortSignal),
		);
	});
});

describe('workspace permission defaults', () => {
	it('keeps an unsaved script default after failure and writes the independent Local limit', async () => {
		const onSave = vi.fn().mockRejectedValueOnce(new Error('Synthetic settings error')).mockResolvedValue(undefined);
		render(ScriptDefaultsEditor, {
			rules: { stop_chat: 'deny' }, limits: { allowWorkspaceReads: false }, enabled: false, onSave,
		});
		expect(select('Stop chat').value).toBe('deny');
		expect(select('Delete direct child chat').value).toBe('ask');
		expect(select('Read chat').value).toBe('deny');
		const details = select('Include extra categories (requires Read chat)');
		expect(details.value).toBe('deny');
		expect(within(details).getByRole('option', { name: 'Ask' })).toBeTruthy();
		await fireEvent.change(select('Read chat'), { target: { value: 'ask' } });
		await fireEvent.click(screen.getByRole('switch', { name: 'Allow workspace reads on Local' }));
		await fireEvent.click(screen.getByRole('switch', { name: 'Enable scripts' }));
		expect(onSave).not.toHaveBeenCalled();
		const save = screen.getByRole('button', { name: 'Save' });
		await fireEvent.click(save);
		expect((await screen.findByRole('alert')).textContent).toContain('Synthetic settings error');
		expect(select('Read chat').value).toBe('ask');
		await fireEvent.click(save);
		expect(onSave.mock.calls).toEqual(Array(2).fill([
			{ stop_chat: 'deny', read_chat: 'ask' },
			{ allowWorkspaceReads: true },
			true,
		]));
	});

	it('saves CLI rules separately from their execution scope and never offers Ask', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);
		render(CliDefaultsEditor, { defaults: cliDefaults, onSave });
		expect(within(select('Workspace-wide reads')).queryByRole('option', { name: 'Ask' })).toBeNull();
		await fireEvent.change(select('Workspace-wide reads'), { target: { value: 'allow' } });
		await fireEvent.change(select('Execution scope'), { target: { value: 'this-executor' } });
		expect(onSave).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(onSave).toHaveBeenCalledExactlyOnceWith({
			rules: { ...cliDefaults.rules, workspace_read: 'allow' },
			scope: 'this-executor',
		});
	});
});
