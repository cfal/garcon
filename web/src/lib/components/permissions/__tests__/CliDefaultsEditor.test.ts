import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import type {
	CliDefaults,
	CliPermissionKey,
	WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import CliDefaultsEditor from '../CliDefaultsEditor.svelte';

const ruleLabels: Record<CliPermissionKey, string> = {
	chat_metadata: 'Chat metadata',
	transcripts: 'Transcripts, search and exports',
	workspace_read: 'Workspace-wide reads',
	execution: 'Start and resume',
	control: 'Control running chats',
	provider_permissions: 'Answer provider permissions',
	read_schedules: 'Read schedules',
	write_schedules: 'Write schedules',
	read_tickets: 'Read tickets',
	write_tickets: 'Write tickets',
	maintenance: 'Workspace maintenance',
};

const groups: { label: string; count: number; keys: CliPermissionKey[] }[] = [
	{ label: 'Chats', count: 3, keys: ['chat_metadata', 'transcripts', 'workspace_read'] },
	{ label: 'Execution', count: 3, keys: ['execution', 'control', 'provider_permissions'] },
	{ label: 'Scheduling', count: 2, keys: ['read_schedules', 'write_schedules'] },
	{ label: 'Tickets', count: 2, keys: ['read_tickets', 'write_tickets'] },
	{ label: 'Maintenance', count: 1, keys: ['maintenance'] },
];

const cliDefaults: CliDefaults = {
	scope: 'this-executor',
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

const snapshot = {
	masterEnabled: true,
	scriptPolicyConfigured: true,
	scriptsEnabled: true,
	scriptDefaults: {},
	localScriptLimits: { allowWorkspaceReads: false },
	cliDefaults,
	policyRevision: 'workspace-one',
	builtInProfiles: [],
	profiles: [],
	resolvedScriptDefaults: SCRIPT_PERMISSION_BUILT_INS,
} satisfies WorkspaceScriptPolicySnapshot;

async function openRules(): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: 'Edit 11 rules' }));
}

async function expandGroup(label: string, count: number): Promise<HTMLElement> {
	const summary = screen.getByText(`${label} (${count})`).closest('summary');
	if (!summary) throw new Error(`Missing summary for ${label}`);
	const details = summary.parentElement as HTMLElement;
	if (!(details as HTMLDetailsElement).open) await fireEvent.click(summary);
	return details;
}

function scopeSelect(): HTMLSelectElement {
	return screen.getByRole('combobox', { name: 'Execution scope' }) as HTMLSelectElement;
}

function ruleGroup(label: string, container: HTMLElement = document.body): HTMLElement {
	return within(container).getByRole('group', { name: label });
}

function radio(label: string, value: 'Allow' | 'Deny', container: HTMLElement): HTMLInputElement {
	return within(ruleGroup(label, container)).getByRole('radio', {
		name: value,
	}) as HTMLInputElement;
}

describe('CliDefaultsEditor', () => {
	it('shows the remote account risk and edits scope and all eleven rules without Ask', async () => {
		render(CliDefaultsEditor, { snapshot, onSave: vi.fn().mockResolvedValue(undefined) });
		expect(screen.getByRole('heading', { name: 'Remote CLI defaults' })).toBeTruthy();
		expect(
			screen.getByText('Global uses these rules and scope. Custom may inherit individual rules.'),
		).toBeTruthy();
		expect(
			screen.getByText(
				"CLI access applies to the worker's OS account. Shell processes can use it even when the chat's scripts are Off.",
			),
		).toBeTruthy();
		expect(scopeSelect().value).toBe('this-executor');
		expect(within(scopeSelect()).getByRole('option', { name: 'This executor only' })).toBeTruthy();
		expect(within(scopeSelect()).getByRole('option', { name: 'All executors' })).toBeTruthy();
		const toggle = screen.getByRole('button', { name: 'Edit 11 rules' });
		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		expect(screen.queryByRole('searchbox', { name: 'Search rules' })).toBeNull();

		await openRules();
		expect(toggle.getAttribute('aria-expanded')).toBe('true');
		for (const group of groups) {
			const details = await expandGroup(group.label, group.count);
			for (const key of group.keys) {
				const label = ruleLabels[key];
				expect(radio(label, 'Allow', details)).toBeTruthy();
				expect(radio(label, 'Deny', details)).toBeTruthy();
				expect(within(ruleGroup(label, details)).queryByRole('radio', { name: 'Ask' })).toBeNull();
			}
		}
		expect(screen.getAllByRole('radio')).toHaveLength(22);
		expect(screen.queryByText('Ask')).toBeNull();
	});

	it('keeps scope edits local until Save and warns when access widens', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);
		const onDirty = vi.fn();
		render(CliDefaultsEditor, { snapshot, onSave, onDirty });
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
		await fireEvent.change(scopeSelect(), { target: { value: 'all-executors' } });
		expect(onSave).not.toHaveBeenCalled();
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(true));
		expect(
			screen.getByText('Saving widens remote CLI access for executors that use these defaults.'),
		).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
		expect(onSave).toHaveBeenCalledExactlyOnceWith(snapshot, {
			rules: cliDefaults.rules,
			scope: 'all-executors',
		});
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
	});

	it('preserves sparse defaults and drops edits reverted to the saved value', async () => {
		const sparse = {
			...snapshot,
			cliDefaults: { scope: 'this-executor', rules: { transcripts: 'allow' } },
		} satisfies WorkspaceScriptPolicySnapshot;
		const onSave = vi.fn().mockResolvedValue(undefined);
		const onDirty = vi.fn();
		render(CliDefaultsEditor, { snapshot: sparse, onSave, onDirty });
		await openRules();
		const chats = await expandGroup('Chats', 3);
		await fireEvent.click(radio('Workspace-wide reads', 'Allow', chats));
		expect(onSave).not.toHaveBeenCalled();
		expect(
			screen.getByText('Saving widens remote CLI access for executors that use these defaults.'),
		).toBeTruthy();
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
		expect(onSave).toHaveBeenCalledExactlyOnceWith(sparse, {
			rules: { transcripts: 'allow', workspace_read: 'allow' },
			scope: 'this-executor',
		});

		const reopened = await expandGroup('Chats', 3);
		await fireEvent.click(radio('Workspace-wide reads', 'Deny', reopened));
		expect(onSave).toHaveBeenCalledTimes(1);
		expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull();
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
	});

	it('reviews changed defaults after a conflict before saving the draft against the refreshed base', async () => {
		const onSave = vi.fn().mockRejectedValueOnce(new Error('409')).mockResolvedValue(undefined);
		const view = render(CliDefaultsEditor, { snapshot, onSave });
		await fireEvent.change(scopeSelect(), { target: { value: 'all-executors' } });
		await openRules();
		const chats = await expandGroup('Chats', 3);
		await fireEvent.click(radio('Workspace-wide reads', 'Allow', chats));
		const save = screen.getByRole('button', { name: 'Save CLI defaults' }) as HTMLButtonElement;
		await fireEvent.click(save);
		expect((await screen.findByRole('alert')).textContent).toBe('409');
		const next = {
			...snapshot,
			policyRevision: 'workspace-two',
			cliDefaults: { ...cliDefaults, rules: { transcripts: 'allow', workspace_read: 'deny' } },
		} satisfies WorkspaceScriptPolicySnapshot;

		await view.rerender({ snapshot: next, onSave });
		expect(
			screen.getByText(
				'Workspace settings changed while you were editing. Review your edits before saving.',
			),
		).toBeTruthy();
		expect(radio('Workspace-wide reads', 'Allow', chats).checked).toBe(true);
		expect(save.disabled).toBe(true);
		await fireEvent.submit(save.form!);
		expect(onSave).toHaveBeenCalledTimes(1);
		await fireEvent.click(screen.getByRole('button', { name: 'Review with latest CLI defaults' }));
		expect(onSave).toHaveBeenCalledTimes(1);
		expect(scopeSelect().value).toBe('all-executors');
		expect(screen.queryByRole('alert')).toBeNull();
		await fireEvent.click(save);
		expect(onSave).toHaveBeenNthCalledWith(2, next, {
			rules: { transcripts: 'allow', workspace_read: 'allow' },
			scope: 'all-executors',
		});
		await waitFor(() => expect(save.isConnected).toBe(false));
	});

	it.each([
		['Keep my overlapping edits', { chat_metadata: 'deny' }],
		['Use latest for overlapping edits', {}],
		['Cancel', null],
	] as const)('resolves a concurrent rule removal with %s', async (name, rules) => {
		const onSave = vi.fn().mockResolvedValue(undefined);
		const view = render(CliDefaultsEditor, { snapshot, onSave });
		await fireEvent.change(scopeSelect(), { target: { value: 'all-executors' } });
		await openRules();
		await fireEvent.click(radio('Chat metadata', 'Deny', await expandGroup('Chats', 3)));
		const next = {
			...snapshot,
			policyRevision: 'workspace-two',
			cliDefaults: { ...cliDefaults, rules: {} },
		};
		await view.rerender({ snapshot: next, onSave });
		expect(screen.getByText(/You also edited Chat metadata/)).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name }));
		expect(onSave).not.toHaveBeenCalled();
		if (!rules) {
			expect(scopeSelect().value).toBe('this-executor');
			expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull();
			return;
		}
		await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
		expect(onSave).toHaveBeenCalledExactlyOnceWith(next, { rules, scope: 'all-executors' });
	});

	it.each([
		{ outcome: 'failed', message: 'Synthetic settings error' },
		{ outcome: 'unknown', message: 'Synthetic unknown outcome' },
	])(
		'retains edits after a $outcome save outcome and restores the latest snapshot on Cancel',
		async ({ message }) => {
			const onSave = vi.fn().mockRejectedValueOnce(new Error(message)).mockResolvedValue(undefined);
			const onDirty = vi.fn();
			const view = render(CliDefaultsEditor, { snapshot, onSave, onDirty });
			await fireEvent.change(scopeSelect(), { target: { value: 'all-executors' } });
			const next = { ...snapshot, policyRevision: 'workspace-two' };
			await view.rerender({ snapshot: next, onSave, onDirty });
			await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
			expect((await screen.findByRole('alert')).textContent).toBe(message);
			expect(scopeSelect().value).toBe('all-executors');
			expect(screen.getByRole('button', { name: 'Save CLI defaults' })).toBeTruthy();
			expect(onSave).toHaveBeenCalledTimes(1);
			await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
			await waitFor(() =>
				expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull(),
			);
			expect(scopeSelect().value).toBe('this-executor');
			expect(
				screen.queryByText(
					'Workspace settings changed while you were editing. Review your edits before saving.',
				),
			).toBeNull();
			await waitFor(() =>
				expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Edit 11 rules' })),
			);
			await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
		},
	);

	it('disables editing while disabled and ignores duplicate submits while saving', async () => {
		const view = render(CliDefaultsEditor, { snapshot, onSave: vi.fn(), disabled: true });
		expect(scopeSelect().disabled).toBe(true);
		await openRules();
		const chats = await expandGroup('Chats', 3);
		expect(radio('Workspace-wide reads', 'Allow', chats).disabled).toBe(true);
		expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull();

		const pending = Promise.withResolvers<void>();
		const onSave = vi.fn(() => pending.promise);
		await view.rerender({ snapshot, onSave, disabled: false });
		await fireEvent.change(scopeSelect(), { target: { value: 'all-executors' } });
		const save = screen.getByRole('button', { name: 'Save CLI defaults' }) as HTMLButtonElement;
		await fireEvent.click(save);
		expect(save.disabled).toBe(true);
		expect(save.textContent?.trim()).toBe('Saving...');
		expect(scopeSelect().disabled).toBe(true);
		expect(screen.getByRole('button', { name: 'Cancel' })).toHaveProperty('disabled', true);
		await fireEvent.submit(save.form!);
		expect(onSave).toHaveBeenCalledTimes(1);
		pending.resolve();
		await waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull(),
		);
	});

	it('applies one bulk patch and restores it with Undo', async () => {
		render(CliDefaultsEditor, { snapshot, onSave: vi.fn().mockResolvedValue(undefined) });
		await openRules();
		const chats = await expandGroup('Chats', 3);
		await fireEvent.click(within(chats).getByRole('button', { name: 'Allow (2)' }));
		expect(radio('Transcripts, search and exports', 'Allow', chats).checked).toBe(true);
		expect(radio('Workspace-wide reads', 'Allow', chats).checked).toBe(true);
		expect(radio('Chat metadata', 'Allow', chats).checked).toBe(true);
		expect(screen.getByText(/Changed 2\. Skipped 1\./)).toBeTruthy();
		expect(screen.getByRole('button', { name: 'Save CLI defaults' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Undo group change' }));
		expect(radio('Transcripts, search and exports', 'Deny', chats).checked).toBe(true);
		expect(radio('Workspace-wide reads', 'Deny', chats).checked).toBe(true);
		expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull();
	});

	it('filters to changed rules against the captured baseline', async () => {
		render(CliDefaultsEditor, { snapshot, onSave: vi.fn().mockResolvedValue(undefined) });
		await openRules();
		const chats = await expandGroup('Chats', 3);
		await fireEvent.click(radio('Workspace-wide reads', 'Allow', chats));
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Changed only' }));
		expect(screen.getByText('Changes (1)')).toBeTruthy();
		expect(screen.getByRole('group', { name: 'Workspace-wide reads' })).toBeTruthy();
		expect(screen.queryByRole('group', { name: 'Chat metadata' })).toBeNull();
		expect(screen.queryByRole('group', { name: 'Start and resume' })).toBeNull();
	});

	it('does not save unchanged values when a rule is reverted', async () => {
		const onSave = vi.fn().mockResolvedValue(undefined);
		render(CliDefaultsEditor, { snapshot, onSave });
		await openRules();
		const chats = await expandGroup('Chats', 3);
		await fireEvent.click(radio('Chat metadata', 'Deny', chats));
		expect(screen.getByRole('button', { name: 'Save CLI defaults' })).toBeTruthy();
		expect(
			screen.queryByText('Saving widens remote CLI access for executors that use these defaults.'),
		).toBeNull();
		await fireEvent.click(radio('Chat metadata', 'Allow', chats));
		expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull();
		await fireEvent.change(scopeSelect(), { target: { value: 'all-executors' } });
		expect(screen.getByRole('button', { name: 'Save CLI defaults' })).toBeTruthy();
		await fireEvent.change(scopeSelect(), { target: { value: 'this-executor' } });
		expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull();
		expect(onSave).not.toHaveBeenCalled();
	});

	it('retries a failed save with the same captured base and clears the draft on success', async () => {
		const onSave = vi
			.fn()
			.mockRejectedValueOnce(new Error('Synthetic failure'))
			.mockResolvedValue(undefined);
		render(CliDefaultsEditor, { snapshot, onSave });
		await fireEvent.change(scopeSelect(), { target: { value: 'all-executors' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
		expect((await screen.findByRole('alert')).textContent).toBe('Synthetic failure');
		expect(scopeSelect().value).toBe('all-executors');
		await fireEvent.click(screen.getByRole('button', { name: 'Save CLI defaults' }));
		await waitFor(() =>
			expect(screen.queryByRole('button', { name: 'Save CLI defaults' })).toBeNull(),
		);
		expect(onSave).toHaveBeenCalledTimes(2);
		expect(onSave).toHaveBeenNthCalledWith(2, snapshot, {
			rules: cliDefaults.rules,
			scope: 'all-executors',
		});
		expect(screen.queryByRole('alert')).toBeNull();
	});
});
