import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import { SCRIPT_PERMISSION_KEYS, type CliDefaults, type EffectiveScriptPolicy } from '$shared/script-permissions';
import CliPermissionsDialog from '../CliPermissionsDialog.svelte';
import ScriptPermissionsDialog from '../ScriptPermissionsDialog.svelte';

function effectivePolicy(locked: boolean): EffectiveScriptPolicy {
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => {
		const value = SCRIPT_PERMISSION_BUILT_INS[key];
		const constraint = locked && ['list_chats', 'search_transcripts', 'read_chat'].includes(key)
			? 'executor-limit' : undefined;
		return [key, { value, globalValue: value, constraint }];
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
	return screen.getByRole('combobox', { name, exact: true }) as HTMLSelectElement;
}

describe('ScriptPermissionsDialog', () => {
	it('keeps Custom edits across mode previews, without removing a locked saved override', async () => {
		const callbacks = dialogCallbacks();
		render(ScriptPermissionsDialog, {
			...callbacks,
			chatTitle: 'Synthetic parent chat',
			saved: { mode: 'custom', rules: { read_chat: 'ask' } },
			effective: effectivePolicy(true),
		});
		expect(select('Read chat').disabled).toBe(true);
		expect(select('Read chat').value).toBe('ask');
		expect(within(select('Get this chat\'s ID')).queryByRole('option', { name: 'Ask' })).toBeNull();
		await fireEvent.change(select('Start agent'), { target: { value: 'deny' } });
		await fireEvent.change(select('Mode'), { target: { value: 'bypass' } });

		expect(screen.getAllByRole('combobox')).toHaveLength(1);
		const delegation = within(screen.getByRole('region', { name: 'Delegation' }));
		expect(delegation.queryByText('Ask')).toBeNull();
		const workspace = within(screen.getByRole('region', { name: 'Workspace' }));
		expect(workspace.getAllByText('Deny')).toHaveLength(3);
		expect(callbacks.onSave).not.toHaveBeenCalled();

		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		expect(select('Start agent').value).toBe('deny');
		expect(select('Read chat').value).toBe('ask');
		await fireEvent.click(screen.getByRole('button', { name: 'Save', exact: true }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: { read_chat: 'ask', start_agent: 'deny' } },
			expect.any(AbortSignal),
			undefined,
		);
	});

	it('starts a new Custom draft with inherited choices, not the Bypass preview', async () => {
		const callbacks = dialogCallbacks();
		render(ScriptPermissionsDialog, {
			...callbacks,
			saved: { mode: 'bypass' },
			effective: effectivePolicy(false),
			chatTitle: 'Synthetic chat',
		});
		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		expect(select('Delete direct child').value).toBe('global');
		expect(within(select('Delete direct child')).getByRole('option', { name: 'Global (Ask)' })).toBeTruthy();
		expect(select('Read chat').disabled).toBe(false);
		expect(within(select('Read chat')).getByRole('option', { name: 'Global (Deny)' })).toBeTruthy();
		expect(within(select('Read chat')).getByRole('option', { name: 'Ask' })).toBeTruthy();
		await fireEvent.change(select('Mode'), { target: { value: 'off' } });
		const wrapper = within(screen.getByRole('region', { name: 'This chat' }));
		expect(wrapper.getAllByText('Deny')).toHaveLength(2);
		await fireEvent.click(screen.getByRole('button', { name: 'Save', exact: true }));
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
		await fireEvent.click(screen.getByRole('button', { name: 'Save', exact: true }));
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
