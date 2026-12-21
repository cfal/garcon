import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import { SCRIPT_PERMISSION_KEYS, type EffectiveScriptPolicy, type ScriptPermissions } from '$shared/script-permissions';
import ScriptPermissionsDialog from '../ScriptPermissionsDialog.svelte';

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

const dialogCallbacks = () => ({
	onSave: vi.fn().mockResolvedValue(undefined),
	onClose: vi.fn(),
	getFocusReturnTarget: () => null,
});

function select(name: string): HTMLSelectElement {
	return screen.getByRole('combobox', { name }) as HTMLSelectElement;
}

async function openGroup(label: string): Promise<void> {
	const summary = screen.getByText(label);
	const details = summary.closest('details');
	if (details && !details.open) await fireEvent.click(summary);
}

function ruleRow(name: string): HTMLElement {
	return screen.getByRole('group', { name });
}

function groupContainer(label: string): HTMLElement {
	const summary = screen.getByText(label);
	return summary.closest('details') as HTMLElement;
}

function ruleRadio(rule: string, option: string): HTMLInputElement {
	return within(ruleRow(rule)).getByRole('radio', { name: option }) as HTMLInputElement;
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
		await openGroup('Delegation (10)');
		await fireEvent.click(ruleRadio('Reply to the direct parent', 'Ask'));
		await fireEvent.click(ruleRadio('Watch and read direct child turns', 'Deny'));
		await fireEvent.click(ruleRadio('Retire and archive direct children', 'Allow'));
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
		await openGroup('Workspace (12)');
		const controls = workspaceRules.flatMap((key) => {
			const field = document.querySelector(`fieldset[data-rule="${key}"]`);
			return Array.from(field?.querySelectorAll('input[type="radio"]') ?? []);
		});
		expect(controls).toHaveLength(workspaceRules.length * 4);
		for (const control of controls) expect((control as HTMLInputElement).disabled).toBe(true);
		await openGroup('This chat (3)');
		const row = ruleRadio('Add a row to this chat', 'Ask');
		expect(row.disabled).toBe(false);
		await fireEvent.click(row);
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: { add_row: 'ask' } }, expect.any(AbortSignal), undefined,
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
		expect(screen.getByText(/The chat changed/)).toBeTruthy();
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
		await openGroup('Workspace (12)');
		const locked = ruleRadio('Read chat', 'Ask');
		expect(locked.disabled).toBe(true);
		expect(locked.checked).toBe(true);
		await openGroup('This chat (3)');
		expect(within(ruleRow('Get this chat\'s ID')).queryByRole('radio', { name: 'Ask' })).toBeNull();
		await openGroup('Delegation (10)');
		await fireEvent.click(ruleRadio('Start chat', 'Deny'));
		await fireEvent.change(select('Mode'), { target: { value: 'bypass' } });

		expect(screen.getAllByRole('combobox')).toHaveLength(1);
		await openGroup('Delegation (10)');
		expect(within(ruleRow('Send messages')).getByText('Allow')).toBeTruthy();
		await openGroup('Workspace (12)');
		expect(within(ruleRow('Read chat')).getByText('Deny')).toBeTruthy();
		expect(callbacks.onSave).not.toHaveBeenCalled();

		await fireEvent.change(select('Mode'), { target: { value: 'custom' } });
		await openGroup('Delegation (10)');
		expect(ruleRadio('Start chat', 'Deny').checked).toBe(true);
		await openGroup('Workspace (12)');
		expect(ruleRadio('Read chat', 'Ask').checked).toBe(true);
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
		await openGroup('Delegation (10)');
		expect(ruleRadio('Delete direct child chat', 'Global (Ask)').checked).toBe(true);
		await openGroup('Workspace (12)');
		expect(ruleRadio('Read chat', 'Global (Deny)').checked).toBe(true);
		expect(ruleRadio('Read chat', 'Ask').disabled).toBe(false);
		await fireEvent.change(select('Mode'), { target: { value: 'off' } });
		await openGroup('This chat (3)');
		expect(within(ruleRow('Get this chat\'s ID')).getByText('Deny')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith({ mode: 'off' }, expect.any(AbortSignal), undefined);
	});

	it('filters changed rows against saved rules and applies sparse bulk and undo patches', async () => {
		const callbacks = dialogCallbacks();
		const saved: ScriptPermissions = { mode: 'custom', rules: { send_message: 'allow' } };
		render(ScriptPermissionsDialog, {
			...callbacks,
			chatTitle: 'Synthetic chat',
			saved,
			effective: effectivePolicy(false, saved),
		});
		const changedOnly = screen.getByRole('checkbox', { name: 'Changed only' });
		await fireEvent.click(changedOnly);
		expect(screen.getByText('Changes (0)')).toBeTruthy();
		expect(screen.getByText('No matching rules')).toBeTruthy();
		await fireEvent.click(changedOnly);
		await openGroup('Messaging (1)');
		await fireEvent.click(within(groupContainer('Messaging (1)')).getByRole('button', { name: 'Deny (1)' }));
		await fireEvent.click(changedOnly);
		expect(screen.getByText('Changes (1)')).toBeTruthy();
		expect(screen.getByRole('group', { name: 'Send messages' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Undo group change' }));
		expect(screen.getByText('Changes (0)')).toBeTruthy();
		await fireEvent.click(changedOnly);
		await openGroup('Messaging (1)');
		await fireEvent.click(within(groupContainer('Messaging (1)')).getByRole('button', { name: 'Deny (1)' }));
		await fireEvent.click(changedOnly);
		await fireEvent.click(within(groupContainer('Messaging (1)')).getByRole('button', { name: 'Global (1)' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(callbacks.onSave).toHaveBeenCalledExactlyOnceWith(
			{ mode: 'custom', rules: {} }, expect.any(AbortSignal), undefined,
		);
	});
});
