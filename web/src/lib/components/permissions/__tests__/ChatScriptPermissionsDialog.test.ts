import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, expect, it, vi } from 'vitest';
import {
	getChatScriptPolicy,
	getWorkspaceScriptPolicy,
	revokeScriptGrant,
	setChatScriptPermissions,
} from '$lib/api/script-permissions';
import { createAppShellStore } from '$lib/stores/app-shell.svelte';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import {
	SCRIPT_PERMISSION_KEYS,
	type ChatScriptPolicySnapshot,
	type EffectiveScriptPolicy,
	type EffectiveScriptRule,
	type ScriptPermissionKey,
	type ScriptPermissionProfile,
	type ScriptPermissionValue,
	type ScriptPermissions,
	type ScriptProfileRules,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import ChatScriptPermissionsDialogTestHost from './ChatScriptPermissionsDialogTestHost.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getChatScriptPolicy: vi.fn(),
	getWorkspaceScriptPolicy: vi.fn(),
	setChatScriptPermissions: vi.fn(),
	revokeScriptGrant: vi.fn(),
}));

const target = {
	chatId: '1700000000000001',
	transcriptViewId: null,
	agentOwnershipEpoch: 'epoch-1',
};
const liveTarget = { ...target, transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174' };
const executorId = '00000000-0000-4000-8000-000000000001';

const defaultRules = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, SCRIPT_PERMISSION_BUILT_INS[key]]),
) as ScriptProfileRules;
const supportRules: ScriptProfileRules = {
	...defaultRules,
	read_chat: 'allow',
	schedule: 'allow',
	list_chats: 'ask',
	delete_chat: 'deny',
};
const builtInProfiles: ScriptPermissionProfile[] = [
	{ id: 'read-only', name: 'Read-only', rules: defaultRules },
	{ id: 'user', name: 'User', rules: defaultRules },
	{ id: 'delegator', name: 'Delegator', rules: defaultRules },
	{ id: 'admin', name: 'Admin', rules: defaultRules },
];
const supportProfile: ScriptPermissionProfile = {
	id: '00000000-0000-4000-8000-000000000010',
	name: 'Support',
	rules: supportRules,
};
const workspace: WorkspaceScriptPolicySnapshot = {
	masterEnabled: true,
	scriptPolicyConfigured: true,
	scriptsEnabled: true,
	scriptDefaults: {},
	localScriptLimits: { allowWorkspaceReads: false },
	cliDefaults: { scope: 'this-executor', rules: {} },
	policyRevision: 'workspace-1',
	builtInProfiles,
	profiles: [supportProfile],
	resolvedScriptDefaults: defaultRules,
};

type Constraint = NonNullable<EffectiveScriptRule['constraint']>;

function effectiveFor(
	saved: ScriptPermissions = { mode: 'global' },
	constraints: Partial<Record<ScriptPermissionKey, Constraint>> = {},
): EffectiveScriptPolicy {
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => {
		const globalValue = defaultRules[key];
		const constraint = constraints[key];
		const override = saved.mode === 'custom' ? saved.rules?.[key] : undefined;
		const value = constraint || saved.mode === 'off' ? 'deny'
			: saved.mode === 'bypass' && globalValue === 'ask' ? 'allow'
				: override && override !== 'global' ? override : globalValue;
		return [key, { value, globalValue, ...(constraint ? { constraint } : {}) }];
	})) as EffectiveScriptPolicy;
}

function effectiveWith(
	saved: ScriptPermissions = { mode: 'global' },
	options: {
		constraints?: Partial<Record<ScriptPermissionKey, Constraint>>;
		defaults?: Partial<Record<ScriptPermissionKey, ScriptPermissionValue>>;
	} = {},
): EffectiveScriptPolicy {
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => {
		const globalValue = options.defaults?.[key] ?? defaultRules[key];
		const constraint = options.constraints?.[key];
		const override = saved.mode === 'custom' ? saved.rules?.[key] : undefined;
		const value = constraint || saved.mode === 'off' ? 'deny'
			: saved.mode === 'bypass' && globalValue === 'ask' ? 'allow'
				: override && override !== 'global' ? override : globalValue;
		return [key, { value, globalValue, ...(constraint ? { constraint } : {}) }];
	})) as EffectiveScriptPolicy;
}

function snapshot(overrides: Partial<ChatScriptPolicySnapshot> = {}): ChatScriptPolicySnapshot {
	const scriptPermissions = overrides.scriptPermissions ?? { mode: 'global' };
	const effective = overrides.effective ?? effectiveFor(scriptPermissions);
	return {
		...target,
		policyRevision: 'revision-one',
		scriptPermissions,
		effective,
		approval: null,
		sessionGrants: [],
		activities: [],
		...overrides,
	};
}

const baseSnapshot = snapshot();
const grant = {
	grantId: 'synthetic-grant',
	operation: { summary: 'Read a synthetic transcript', details: ['Synthetic target chat'] },
};
const withGrant = snapshot({ ...liveTarget, sessionGrants: [grant] });

async function openGroup(label: string): Promise<void> {
	const summary = screen.getByText(label);
	const details = summary.closest('details');
	if (details && !details.open) await fireEvent.click(summary);
}

function ruleRadio(rule: string, option: string): HTMLInputElement {
	const row = screen.getByRole('group', { name: rule });
	return within(row).getByRole('radio', { name: option }) as HTMLInputElement;
}

beforeEach(() => {
	vi.resetAllMocks();
	vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue(workspace);
});

it('saves a confirmed absent view without any session grant controls', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(baseSnapshot);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({
		...baseSnapshot, scriptPermissions: { mode: 'off' }, policyRevision: 'revision-two',
	});
	const onSave = vi.fn();
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave } });

	await fireEvent.change(await screen.findByRole('combobox', { name: 'Mode' }), {
		target: { value: 'off' },
	});
	expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect(getChatScriptPolicy).toHaveBeenCalledExactlyOnceWith(target.chatId, expect.any(AbortSignal));
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target, scriptPermissions: { mode: 'off' }, policyRevision: 'revision-one',
	}, expect.any(AbortSignal));
	expect(onSave).toHaveBeenCalledOnce();
	expect(revokeScriptGrant).not.toHaveBeenCalled();
});

it('does not attach a view that appeared before the editor read', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue({
		...baseSnapshot, transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
	});
	const onSave = vi.fn();
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave } });
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
	await screen.findByText(/The chat changed/);
	expect(save.disabled).toBe(true);
	await fireEvent.submit(save.form!);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	expect(onSave).not.toHaveBeenCalled();
});

it('lists the bound session grant and revokes it without changing the saved policy', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(withGrant);
	vi.mocked(revokeScriptGrant).mockResolvedValue({ ...withGrant, sessionGrants: [] });
	const onSave = vi.fn();
	render(ChatScriptPermissionsDialogTestHost, { props: { target: liveTarget, onSave } });
	await screen.findByRole('heading', { name: 'Approvals for this session' });
	const row = screen.getByRole('listitem');
	expect(row.textContent).toContain(grant.operation.summary);
	expect(row.textContent).toContain(grant.operation.details[0]);
	await fireEvent.click(within(row).getByRole('button', { name: 'Revoke' }));
	await waitFor(() => expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull());
	expect(revokeScriptGrant).toHaveBeenCalledExactlyOnceWith(
		{
			chatId: liveTarget.chatId,
			grantId: grant.grantId,
		},
		expect.any(AbortSignal),
	);
	expect(screen.getByRole('combobox', { name: 'Mode' })).toHaveProperty('value', 'global');
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	expect(onSave).not.toHaveBeenCalled();
});

it.each(['failed response', 'stale view'] as const)(
	'reports a %s when revoking a session grant',
	async (failure) => {
		const stale = { ...withGrant, transcriptViewId: '86b228d6-3ab6-4efa-bbd8-4126d9791639' };
		const read = vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(withGrant);
		const revoke = vi.mocked(revokeScriptGrant);
		if (failure === 'stale view') {
			read.mockResolvedValue(stale);
			revoke.mockResolvedValue(stale);
		} else {
			read.mockResolvedValue(withGrant);
			revoke.mockRejectedValue(new Error('Synthetic revoke failure'));
		}
		render(ChatScriptPermissionsDialogTestHost, { props: { target: liveTarget, onSave: vi.fn() } });
		await fireEvent.click(await screen.findByRole('button', { name: 'Revoke' }));
		await waitFor(() =>
			expect(screen.getAllByRole('alert').map((alert) => alert.textContent)).toContain(
				failure === 'stale view'
					? 'The chat changed. Reopen Script permissions to load its current policy.'
					: 'Synthetic revoke failure',
			),
		);
		expect(revoke).toHaveBeenCalledOnce();
		if (failure === 'stale view') {
			expect(screen.queryByRole('button', { name: 'Revoke' })).toBeNull();
			expect(screen.getByRole('button', { name: 'Save' })).toHaveProperty('disabled', true);
		} else {
			expect(await screen.findByRole('button', { name: 'Revoke' })).toBeTruthy();
		}
	},
);

it('previews a profile diff and stages a concrete Custom copy after widening confirmation', async () => {
	const saved: ScriptPermissions = { mode: 'custom', rules: { read_chat_details: 'ask' } };
	const policy = snapshot({
		scriptPermissions: saved,
		effective: effectiveFor(saved, { read_chat_details: 'executor-limit' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValue(policy);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({
		...policy,
		policyRevision: 'revision-two',
		scriptPermissions: { mode: 'custom', rules: { ...supportRules, read_chat_details: 'ask' } },
	});
	const onSave = vi.fn();
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave } });

	const support = await screen.findByRole('button', { name: 'Support' });
	expect(getWorkspaceScriptPolicy).toHaveBeenCalledExactlyOnceWith(expect.any(AbortSignal));
	await fireEvent.click(support);
	expect(screen.getByText('Read chat changes from Deny to Allow')).toBeTruthy();
	expect(screen.getByText('Delete direct child chat changes from Ask to Deny')).toBeTruthy();
	expect(screen.getByText('This profile widens script permissions in this chat.')).toBeTruthy();
	expect(screen.getByText('1 locked rule will be skipped.')).toBeTruthy();
	const apply = screen.getByRole<HTMLButtonElement>('button', { name: 'Apply profile' });
	expect(apply.disabled).toBe(true);
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand this profile widens script permissions in this chat',
	}));
	expect(apply.disabled).toBe(false);
	await fireEvent.click(apply);
	expect(screen.getByText('Applied Support as a Custom copy.')).toBeTruthy();
	expect(screen.getByText('Partial application. The profile skipped 1 rule because it was locked.')).toBeTruthy();
	expect(screen.getByText('After a cap lifts, skipped rules use their saved setting or workspace default. Review them before saving.')).toBeTruthy();
	const appliedStatus = screen.getByText('Applied Support as a Custom copy.').parentElement!;
	expect(within(appliedStatus).getByText('Include extra categories (requires Read chat)')).toBeTruthy();
	expect(screen.getByRole('combobox', { name: 'Mode' })).toHaveProperty('value', 'custom');

	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-one',
		scriptPermissions: { mode: 'custom', rules: { ...supportRules, read_chat_details: 'ask' } },
	}, expect.any(AbortSignal));
	expect(onSave).toHaveBeenCalledOnce();
});

it('requires confirmation when an all-deny profile moves Off to Custom and a skipped read inherits Allow', async () => {
	const saved: ScriptPermissions = { mode: 'off' };
	const defaults = { read_chat: 'allow' } as const;
	const constraints = { read_chat: 'executor-limit' } as const;
	const denyAll = Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, 'deny'])) as ScriptProfileRules;
	vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue({
		...workspace,
		resolvedScriptDefaults: { ...defaultRules, ...defaults },
		profiles: [{ ...supportProfile, name: 'Deny all', rules: denyAll }],
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValue(snapshot({
		scriptPermissions: saved, effective: effectiveWith(saved, { defaults, constraints }),
	}));
	vi.mocked(setChatScriptPermissions).mockImplementation(async ({ scriptPermissions }) => snapshot({
		scriptPermissions, effective: effectiveWith(scriptPermissions, { defaults, constraints }),
		policyRevision: 'revision-two',
	}));
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });
	await fireEvent.click(await screen.findByRole('button', { name: 'Deny all' }));
	expect(screen.getByText('Read chat stays denied while locked. The profile skips this rule, so Custom inherits the workspace default (Allow) instead of Deny when the limit lifts.')).toBeTruthy();
	const apply = screen.getByRole<HTMLButtonElement>('button', { name: 'Apply profile' });
	expect(apply.disabled).toBe(true);
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand this profile widens script permissions in this chat',
	}));
	await fireEvent.click(apply);
	await openGroup('Workspace (12)');
	expect(ruleRadio('Read chat', 'Allow').disabled).toBe(true);
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(setChatScriptPermissions).toHaveBeenCalledOnce());
	const [{ scriptPermissions }] = vi.mocked(setChatScriptPermissions).mock.calls[0];
	const expected: ScriptPermissions['rules'] = { ...denyAll };
	delete expected.read_chat;
	expect(scriptPermissions).toEqual({ mode: 'custom', rules: expected });
	expect(effectiveWith(scriptPermissions, { defaults, constraints }).read_chat.value).toBe('deny');
	expect(effectiveWith(scriptPermissions, { defaults }).read_chat.value).toBe('allow');
});

it('preserves inheritance for locked rules when applying a profile', async () => {
	const saved: ScriptPermissions = { mode: 'global' };
	const policy = snapshot({
		scriptPermissions: saved,
		effective: effectiveFor(saved, { read_chat_details: 'executor-limit' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValue(policy);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({ ...policy, policyRevision: 'revision-two' });
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });

	await fireEvent.click(await screen.findByRole('button', { name: 'Support' }));
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand this profile widens script permissions in this chat',
	}));
	await fireEvent.click(screen.getByRole('button', { name: 'Apply profile' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(setChatScriptPermissions).toHaveBeenCalledOnce());
	const expectedRules: Partial<Record<ScriptPermissionKey, ScriptPermissionValue>> = { ...supportRules };
	delete expectedRules.read_chat_details;
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-one',
		scriptPermissions: { mode: 'custom', rules: expectedRules },
	}, expect.any(AbortSignal));
});

it('previews a profile without staging it until applied', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(baseSnapshot);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({ ...baseSnapshot, policyRevision: 'revision-two' });
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });

	await fireEvent.click(await screen.findByRole('button', { name: 'Support' }));
	expect(screen.getByText('Read chat changes from Deny to Allow')).toBeTruthy();
	expect(screen.getByRole('combobox', { name: 'Mode' })).toHaveProperty('value', 'global');
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(setChatScriptPermissions).toHaveBeenCalledOnce());
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-one',
		scriptPermissions: { mode: 'global' },
	}, expect.any(AbortSignal));
});

it('discards a staged profile copy when cancelled without writing', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(baseSnapshot);
	const onSave = vi.fn();
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave } });

	await fireEvent.click(await screen.findByRole('button', { name: 'Support' }));
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand this profile widens script permissions in this chat',
	}));
	await fireEvent.click(screen.getByRole('button', { name: 'Apply profile' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	expect(onSave).not.toHaveBeenCalled();
});

it('shows a catalog error and retries the profile read', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(baseSnapshot);
	vi.mocked(getWorkspaceScriptPolicy)
		.mockRejectedValueOnce(new Error('Synthetic catalog failure'))
		.mockResolvedValueOnce(workspace);
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });

	expect(await screen.findByText('Synthetic catalog failure')).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
	expect(await screen.findByRole('button', { name: 'Support' })).toBeTruthy();
	expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2);
});

it('aborts the profile read when closed', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(baseSnapshot);
	let resolveCatalog!: (value: WorkspaceScriptPolicySnapshot) => void;
	vi.mocked(getWorkspaceScriptPolicy).mockImplementationOnce(() => new Promise((resolve) => {
		resolveCatalog = resolve;
	}));
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });

	await screen.findByRole('combobox', { name: 'Mode' });
	await waitFor(() => expect(getWorkspaceScriptPolicy).toHaveBeenCalledOnce());
	const signal = vi.mocked(getWorkspaceScriptPolicy).mock.calls[0]![0];
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect(signal.aborted).toBe(true);
	resolveCatalog(workspace);
});

it('requires fresh review after a stale workspace or executor edit', async () => {
	const first = snapshot({ policyRevision: 'revision-one' });
	const second = snapshot({ policyRevision: 'revision-two' });
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	vi.mocked(getWorkspaceScriptPolicy)
		.mockResolvedValueOnce(workspace)
		.mockResolvedValueOnce({ ...workspace, policyRevision: 'workspace-2' });
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn(), wsControl } });

	await fireEvent.click(await screen.findByRole('button', { name: 'Support' }));
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand this profile widens script permissions in this chat',
	}));
	await fireEvent.click(screen.getByRole('button', { name: 'Apply profile' }));
	expect(screen.getByText('Applied Support as a Custom copy.')).toBeTruthy();
	wsControl.invalidate?.();
	await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(2));
	expect(await screen.findByText(/The chat changed/)).toBeTruthy();
	await waitFor(() => expect(getWorkspaceScriptPolicy).toHaveBeenCalledTimes(2));
	expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Save' }).disabled).toBe(true);
	expect(screen.getByRole('combobox', { name: 'Mode' })).toHaveProperty('value', 'custom');
	expect(screen.getByText('Applied Support as a Custom copy.')).toBeTruthy();
});

it.each(['deny', 'global'] as const)('rebases an untouched locked allow onto refreshed %s', async (choice) => {
	const first = snapshot({ scriptPermissions: { mode: 'custom', rules: { read_chat: 'allow' } } });
	const rules = choice === 'global' ? {} : { read_chat: choice };
	const saved: ScriptPermissions = { mode: 'custom', rules };
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: saved,
		effective: effectiveFor(saved, { read_chat: 'executor-limit' }),
	});
	const expected = { mode: 'custom', rules: { ...rules, send_message: 'deny' } } as const;
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	vi.mocked(setChatScriptPermissions).mockResolvedValue(snapshot({
		policyRevision: 'revision-three',
		scriptPermissions: expected,
	}));
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn(), wsControl } });
	await screen.findByRole('combobox', { name: 'Mode' });
	await openGroup('Messaging (1)');
	await fireEvent.click(ruleRadio('Send messages', 'Deny'));
	wsControl.invalidate?.();
	const label = choice === 'global' ? 'Inherit' : 'Deny';
	expect(await screen.findByText(`Read chat keeps ${label}. Workspace reads are disabled for this executor.`)).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Keep draft with refreshed settings' }));
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-two',
		scriptPermissions: expected,
	}, expect.any(AbortSignal)));
});

it('reviews refreshed defaults, limits and locked choices, then saves the retained draft at the new revision', async () => {
	const first = snapshot({
		policyRevision: 'revision-one',
		scriptPermissions: { mode: 'global' },
		effective: effectiveWith({ mode: 'global' }),
	});
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: { mode: 'global' },
		effective: effectiveWith({ mode: 'global' }, {
			defaults: { schedule: 'deny' },
			constraints: { read_chat: 'executor-limit', list_chats: 'executor-limit' },
		}),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({
		...second,
		policyRevision: 'revision-three',
		scriptPermissions: { mode: 'custom', rules: { send_message: 'deny', read_chat: 'allow' } },
	});
	const onSave = vi.fn();
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave, wsControl } });

	await fireEvent.change(await screen.findByRole('combobox', { name: 'Mode' }), {
		target: { value: 'custom' },
	});
	await openGroup('Messaging (1)');
	await fireEvent.click(ruleRadio('Send messages', 'Deny'));
	await openGroup('Workspace (12)');
	await fireEvent.click(ruleRadio('Read chat', 'Allow'));

	wsControl.invalidate?.();
	await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(2));
	expect(await screen.findByText(/The chat changed/)).toBeTruthy();
	expect(screen.getByText('Schedule a prompt in this chat default changes from Ask to Deny')).toBeTruthy();
	expect(screen.getByText('Read chat is now limited. Workspace reads are disabled for this executor.')).toBeTruthy();
	expect(screen.getByText('List chats is now limited. Workspace reads are disabled for this executor.')).toBeTruthy();
	const retain = screen.getByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(retain.disabled).toBe(true);
	await fireEvent.click(screen.getByRole('radio', { name: 'Keep my edit (Allow)' }));
	expect(retain.disabled).toBe(true);
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand keeping this draft widens script permissions in this chat',
	}));
	expect(screen.getByText('Read chat keeps your draft setting Allow. The refreshed chat uses Inherit. Workspace reads are disabled for this executor.')).toBeTruthy();
	expect(screen.getByText('List chats keeps Inherit. Workspace reads are disabled for this executor.')).toBeTruthy();
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
	expect(save.disabled).toBe(true);
	expect(retain.disabled).toBe(false);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();

	await fireEvent.click(retain);
	expect(screen.queryByText('Review refreshed permissions')).toBeNull();
	expect(save.disabled).toBe(false);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(save);
	await waitFor(() => expect(onSave).toHaveBeenCalledOnce());
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-two',
		scriptPermissions: { mode: 'custom', rules: { send_message: 'deny', read_chat: 'allow' } },
	}, expect.any(AbortSignal));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
});

it('cancels a stale review without writing', async () => {
	const first = snapshot({
		policyRevision: 'revision-one',
		scriptPermissions: { mode: 'global' },
		effective: effectiveWith({ mode: 'global' }),
	});
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: { mode: 'global' },
		effective: effectiveWith({ mode: 'global' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	const onSave = vi.fn();
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave, wsControl } });

	await fireEvent.change(await screen.findByRole('combobox', { name: 'Mode' }), {
		target: { value: 'custom' },
	});
	wsControl.invalidate?.();
	await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(2));
	expect(await screen.findByText('Review refreshed permissions')).toBeTruthy();
	await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	expect(onSave).not.toHaveBeenCalled();
});

it('requires an explicit choice for conflicting edits and adopts other refreshed base changes', async () => {
	const firstSaved: ScriptPermissions = {
		mode: 'custom',
		rules: { send_message: 'allow', read_chat: 'deny' },
	};
	const secondSaved: ScriptPermissions = {
		mode: 'custom',
		rules: { send_message: 'ask', read_chat: 'allow', schedule: 'allow' },
	};
	const first = snapshot({
		policyRevision: 'revision-one',
		scriptPermissions: firstSaved,
		effective: effectiveWith(firstSaved),
	});
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: secondSaved,
		effective: effectiveWith(secondSaved),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({
		...second,
		policyRevision: 'revision-three',
	});
	const onSave = vi.fn();
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave, wsControl } });

	await screen.findByRole('combobox', { name: 'Mode' });
	await openGroup('Messaging (1)');
	await fireEvent.click(ruleRadio('Send messages', 'Deny'));
	await openGroup('Workspace (12)');
	await fireEvent.click(ruleRadio('Read chat', 'Ask'));

	wsControl.invalidate?.();
	await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(2));
	expect(await screen.findByText('Rules changed in both places')).toBeTruthy();
	expect(screen.getByText('Your draft uses Deny for Send messages. The refreshed chat uses Ask.')).toBeTruthy();
	expect(screen.getByText('Your draft uses Ask for Read chat. The refreshed chat uses Allow.')).toBeTruthy();
	expect(screen.getByText('Schedule a prompt in this chat saved setting changes from Inherit to Allow')).toBeTruthy();
	const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
	const retain = screen.getByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(save.disabled).toBe(true);
	expect(retain.disabled).toBe(true);

	await fireEvent.click(screen.getByRole('radio', { name: 'Use refreshed setting (Ask)' }));
	expect(retain.disabled).toBe(true);
	await fireEvent.click(screen.getByRole('radio', { name: 'Keep my edit (Ask)' }));
	expect(retain.disabled).toBe(false);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(retain);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(save);
	await waitFor(() => expect(onSave).toHaveBeenCalledOnce());
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-two',
		scriptPermissions: {
			mode: 'custom',
			rules: { send_message: 'ask', read_chat: 'ask', schedule: 'allow' },
		},
	}, expect.any(AbortSignal));
});

it('requires fresh widening confirmation on every stale review', async () => {
	const first = snapshot({
		policyRevision: 'revision-one',
		scriptPermissions: { mode: 'global' },
		effective: effectiveWith({ mode: 'global' }),
	});
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: { mode: 'global' },
		effective: effectiveWith({ mode: 'global' }),
	});
	const third = snapshot({
		policyRevision: 'revision-three',
		scriptPermissions: { mode: 'global' },
		effective: effectiveWith({ mode: 'global' }),
	});
	vi.mocked(getChatScriptPolicy)
		.mockResolvedValueOnce(first)
		.mockResolvedValueOnce(second)
		.mockResolvedValueOnce(third);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({
		...third,
		policyRevision: 'revision-four',
		scriptPermissions: { mode: 'custom', rules: supportRules },
	});
	const onSave = vi.fn();
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave, wsControl } });

	await fireEvent.click(await screen.findByRole('button', { name: 'Support' }));
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand this profile widens script permissions in this chat',
	}));
	await fireEvent.click(screen.getByRole('button', { name: 'Apply profile' }));
	expect(screen.getByText('Applied Support as a Custom copy.')).toBeTruthy();

	wsControl.invalidate?.();
	await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(2));
	expect(await screen.findByText('Keeping this draft widens script permissions in this chat.')).toBeTruthy();
	expect(screen.getByText('Read chat changes from Deny to Allow.')).toBeTruthy();
	const freshConfirm = screen.getByRole<HTMLInputElement>('checkbox', {
		name: 'I understand keeping this draft widens script permissions in this chat',
	});
	const retain = screen.getByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(freshConfirm.checked).toBe(false);
	expect(retain.disabled).toBe(true);
	await fireEvent.click(freshConfirm);
	expect(retain.disabled).toBe(false);
	await fireEvent.click(retain);
	expect(screen.queryByText('Keeping this draft widens script permissions in this chat.')).toBeNull();
	expect(setChatScriptPermissions).not.toHaveBeenCalled();

	wsControl.invalidate?.();
	await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(3));
	expect(await screen.findByText('Keeping this draft widens script permissions in this chat.')).toBeTruthy();
	const secondConfirm = screen.getByRole<HTMLInputElement>('checkbox', {
		name: 'I understand keeping this draft widens script permissions in this chat',
	});
	const secondRetain = screen.getByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(secondConfirm.checked).toBe(false);
	expect(secondRetain.disabled).toBe(true);
	await fireEvent.click(secondConfirm);
	await fireEvent.click(secondRetain);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(onSave).toHaveBeenCalledOnce());
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-three',
		scriptPermissions: { mode: 'custom', rules: supportRules },
	}, expect.any(AbortSignal));
});

it.each(['chat', 'view', 'owner'] as const)(
	'discards a draft when the %s identity changes',
	async (kind) => {
		const first = snapshot({
			policyRevision: 'revision-one',
			scriptPermissions: { mode: 'global' },
			effective: effectiveWith({ mode: 'global' }),
		});
		const nextTarget = kind === 'chat'
			? { ...target, chatId: '1700000000000002' }
			: kind === 'view'
				? { ...target, transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174' }
				: { ...target, agentOwnershipEpoch: 'epoch-2' };
		const other = snapshot({
			...nextTarget,
			policyRevision: 'other-revision',
			scriptPermissions: { mode: 'off' },
			effective: effectiveFor({ mode: 'off' }),
		});
		vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(other);
		const onSave = vi.fn();
		const view = render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave } });

		await fireEvent.change(await screen.findByRole('combobox', { name: 'Mode' }), {
			target: { value: 'custom' },
		});
		await view.rerender({ target: nextTarget, onSave });
		await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(2));
		await waitFor(() =>
			expect(screen.getByRole('combobox', { name: 'Mode' })).toHaveProperty('value', 'off'),
		);
		expect(screen.queryByText('Review refreshed permissions')).toBeNull();
		expect(setChatScriptPermissions).not.toHaveBeenCalled();
		expect(onSave).not.toHaveBeenCalled();
	},
);

it('requires a decision when the refreshed chat mode and the draft both changed', async () => {
	const firstSaved: ScriptPermissions = { mode: 'custom', rules: { send_message: 'deny' } };
	const first = snapshot({
		policyRevision: 'revision-one',
		scriptPermissions: firstSaved,
		effective: effectiveWith(firstSaved),
	});
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: { mode: 'bypass' },
		effective: effectiveWith({ mode: 'bypass' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({
		...second,
		policyRevision: 'revision-three',
		scriptPermissions: { mode: 'off' },
	});
	const onSave = vi.fn();
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave, wsControl } });

	await fireEvent.change(await screen.findByRole('combobox', { name: 'Mode' }), {
		target: { value: 'off' },
	});
	wsControl.invalidate?.();
	await waitFor(() => expect(getChatScriptPolicy).toHaveBeenCalledTimes(2));
	expect(await screen.findByText(
		'Chat mode changed in both places. Your draft uses Off. The refreshed chat uses Bypass.',
	)).toBeTruthy();
	const retain = screen.getByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(retain.disabled).toBe(true);
	await fireEvent.click(screen.getByRole('radio', { name: 'Keep my edit (Off)' }));
	expect(retain.disabled).toBe(false);
	await fireEvent.click(retain);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(onSave).toHaveBeenCalledOnce());
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target,
		policyRevision: 'revision-two',
		scriptPermissions: { mode: 'off' },
	}, expect.any(AbortSignal));
});

it('opens executor permissions for an executor-limited rule when the current executor is known', async () => {
	const policy = snapshot({
		scriptPermissions: { mode: 'global' },
		effective: effectiveFor({ mode: 'global' }, { read_chat: 'executor-limit' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValue(policy);
	const appShell = createAppShellStore();
	render(ChatScriptPermissionsDialogTestHost, {
		props: { target, onSave: vi.fn(), executorId, appShell },
	});

	await screen.findByRole('combobox', { name: 'Mode' });
	await openGroup('Workspace (12)');
	await fireEvent.click(screen.getByRole('button', { name: 'Review limit for Read chat' }));
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	expect(appShell.showSettings).toBe(true);
	expect(appShell.settingsTab).toBe('permissions');
	expect(appShell.permissionTarget).toMatchObject({ section: 'executors', executorId });
});

it('does not leave a draft to open executor permissions', async () => {
	const policy = snapshot({
		scriptPermissions: { mode: 'custom' },
		effective: effectiveFor({ mode: 'custom' }, { read_chat: 'executor-limit' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValue(policy);
	const appShell = createAppShellStore();
	render(ChatScriptPermissionsDialogTestHost, {
		props: { target, onSave: vi.fn(), executorId, appShell },
	});

	await screen.findByRole('combobox', { name: 'Mode' });
	await openGroup('This chat (3)');
	await fireEvent.click(ruleRadio('Add a row to this chat', 'Ask'));
	await openGroup('Workspace (12)');
	await fireEvent.click(screen.getByRole('button', { name: 'Review limit for Read chat' }));
	expect(screen.getByText('Save or cancel your changes before opening executor permissions.')).toBeTruthy();
	expect(appShell.showSettings).toBe(false);
	expect(screen.queryByRole('dialog')).not.toBeNull();
});

it('keeps a user-opened rule group and radio accessible after editing', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(baseSnapshot);
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });

	await fireEvent.change(await screen.findByRole('combobox', { name: 'Mode' }), {
		target: { value: 'custom' },
	});
	await openGroup('This chat (3)');
	const details = screen.getByText('This chat (3)').closest('details')!;
	expect(details.open).toBe(true);
	const deny = ruleRadio("Get this chat's ID", 'Deny');
	deny.focus();
	await fireEvent.click(deny);
	expect(details.open).toBe(true);
	expect(deny.checked).toBe(true);
	expect(document.activeElement).toBe(deny);
	expect(screen.getByRole('group', { name: "Get this chat's ID" })).toBeTruthy();
});

it('omits executor review actions when the current executor is unknown', async () => {
	const policy = snapshot({
		scriptPermissions: { mode: 'global' },
		effective: effectiveFor({ mode: 'global' }, { read_chat: 'executor-limit' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValue(policy);
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });

	await screen.findByRole('combobox', { name: 'Mode' });
	await openGroup('Workspace (12)');
	expect(screen.queryByRole('button', { name: 'Review limit for Read chat' })).toBeNull();
});

it('wraps a maximum length profile name within a touch target', async () => {
	const name = 'x'.repeat(64);
	vi.mocked(getWorkspaceScriptPolicy).mockResolvedValue({ ...workspace, profiles: [{ ...supportProfile, name }] });
	vi.mocked(getChatScriptPolicy).mockResolvedValue(baseSnapshot);
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });
	const button = await screen.findByRole('button', { name });
	for (const token of ['h-auto', 'min-h-11', 'max-w-full', 'wrap-anywhere', 'whitespace-normal']) {
		expect(button.classList.contains(token)).toBe(true);
	}
});

it('keeps the partial copy warning after a cap lifts until the skipped rule is edited', async () => {
	const defaults = { read_chat: 'allow' } as const;
	const first = snapshot({ effective: effectiveWith(undefined, {
		defaults, constraints: { read_chat: 'executor-limit' },
	}) });
	const second = snapshot({ policyRevision: 'revision-two', effective: effectiveWith(undefined, { defaults }) });
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn(), wsControl } });
	await fireEvent.click(await screen.findByRole('button', { name: 'Read-only' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Apply profile' }));
	wsControl.invalidate?.();
	await fireEvent.click(await screen.findByRole('button', { name: 'Keep draft with refreshed settings' }));
	const warning = 'Partial application. The profile skipped 1 rule because it was locked.';
	expect(screen.getByText(warning)).toBeTruthy();
	await openGroup('Messaging (1)');
	await fireEvent.click(ruleRadio('Send messages', 'Deny'));
	expect(screen.getByText(warning)).toBeTruthy();
	await openGroup('Workspace (12)');
	await fireEvent.click(ruleRadio('Read chat', 'Deny'));
	expect(screen.queryByText(warning)).toBeNull();
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
});

it.each(['custom', 'off'] as const)('ignores hidden edits in Off when refreshed mode is %s', async (mode) => {
	const first = snapshot({ scriptPermissions: { mode: 'custom', rules: { read_chat: 'allow' } } });
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: mode === 'custom' ? { mode, rules: { read_chat: 'deny' } } : { mode },
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn(), wsControl } });
	const select = await screen.findByRole('combobox', { name: 'Mode' });
	await openGroup('Workspace (12)');
	await fireEvent.click(ruleRadio('Read chat', 'Ask'));
	await fireEvent.change(select, { target: { value: 'off' } });
	wsControl.invalidate?.();
	const retain = await screen.findByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(retain.disabled).toBe(false);
	expect(screen.queryByText('Rules changed in both places')).toBeNull();
	await fireEvent.click(retain);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
});

it('can accept a simultaneous restriction on a newly locked edit', async () => {
	const first = snapshot({ scriptPermissions: { mode: 'custom', rules: { read_chat: 'ask' } } });
	const saved: ScriptPermissions = { mode: 'custom', rules: { read_chat: 'deny' } };
	const second = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: saved,
		effective: effectiveFor(saved, { read_chat: 'executor-limit' }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(first).mockResolvedValueOnce(second);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({ ...second, policyRevision: 'revision-three' });
	const wsControl: { invalidate?: () => void } = {};
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn(), wsControl } });
	await screen.findByRole('combobox', { name: 'Mode' });
	await openGroup('Workspace (12)');
	await fireEvent.click(ruleRadio('Read chat', 'Allow'));
	wsControl.invalidate?.();
	const retain = await screen.findByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(retain.disabled).toBe(true);
	await fireEvent.click(screen.getByRole('radio', { name: 'Use refreshed setting (Deny)' }));
	expect(retain.disabled).toBe(false);
	await fireEvent.click(retain);
	expect(setChatScriptPermissions).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	await waitFor(() => expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target, policyRevision: 'revision-two', scriptPermissions: saved,
	}, expect.any(AbortSignal)));
});

it('retains a matching complete Custom copy after a lost Save reply without redundant choices', async () => {
	const saved: ScriptPermissions = { mode: 'custom', rules: supportRules };
	const refreshed = snapshot({
		policyRevision: 'revision-two',
		scriptPermissions: saved,
		effective: effectiveWith(saved, { defaults: { schedule: 'deny' } }),
	});
	vi.mocked(getChatScriptPolicy).mockResolvedValueOnce(baseSnapshot).mockResolvedValueOnce(refreshed);
	vi.mocked(setChatScriptPermissions).mockRejectedValueOnce(new Error('Reply lost'));
	render(ChatScriptPermissionsDialogTestHost, { props: { target, onSave: vi.fn() } });
	await fireEvent.click(await screen.findByRole('button', { name: 'Support' }));
	await fireEvent.click(screen.getByRole('checkbox', {
		name: 'I understand this profile widens script permissions in this chat',
	}));
	await fireEvent.click(screen.getByRole('button', { name: 'Apply profile' }));
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	const retain = await screen.findByRole<HTMLButtonElement>('button', { name: 'Keep draft with refreshed settings' });
	expect(setChatScriptPermissions).toHaveBeenCalledExactlyOnceWith({
		...target, policyRevision: 'revision-one', scriptPermissions: saved,
	}, expect.any(AbortSignal));
	expect(screen.getByText('Schedule a prompt in this chat default changes from Ask to Deny')).toBeTruthy();
	expect(screen.queryByText('Rules changed in both places')).toBeNull();
	expect(retain.disabled).toBe(false);
	await fireEvent.click(retain);
	expect(screen.queryByText('Review refreshed permissions')).toBeNull();
	expect(setChatScriptPermissions).toHaveBeenCalledOnce();
});
