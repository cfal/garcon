import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
import type {
	ScriptPermissionProfile,
	ScriptPermissionProfileChange,
	ScriptProfileRules,
	WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import ScriptProfilesEditor from '../ScriptProfilesEditor.svelte';

function rules(overrides: Partial<ScriptProfileRules> = {}): ScriptProfileRules {
	return {
		...Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, 'deny'])),
		...overrides,
	} as ScriptProfileRules;
}

const readOnlyRules = rules({
	chat_id: 'allow',
	list_children: 'allow',
	read_tickets: 'allow',
});
const userRules = rules({
	...readOnlyRules,
	persist: 'allow',
	add_row: 'allow',
	send_message: 'allow',
	reply_parent: 'allow',
	start_chat: 'ask',
	resume_chat: 'ask',
	stop_chat: 'ask',
	watch_turns: 'ask',
	schedule: 'ask',
	write_tickets: 'ask',
	list_chats: 'ask',
	search_transcripts: 'ask',
	read_chat: 'ask',
	read_chat_details: 'ask',
	chat_status: 'ask',
	discover_agents: 'ask',
	read_schedules: 'ask',
});
const delegatorRules = rules({
	...userRules,
	start_chat: 'allow',
	resume_chat: 'allow',
	stop_chat: 'allow',
	watch_turns: 'allow',
});
const supportRules = rules({
	...readOnlyRules,
	read_chat: 'allow',
});
const triageRules = rules({
	...readOnlyRules,
	read_chat: 'ask',
});
const adminRules = rules(
	Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, 'allow'])) as ScriptProfileRules,
);
const supportId = '11111111-1111-4111-8111-111111111111';
const triageId = '33333333-3333-4333-8333-333333333333';

const builtInProfiles: ScriptPermissionProfile[] = [
	{ id: 'read-only', name: 'Read-only', rules: readOnlyRules },
	{ id: 'user', name: 'User', rules: userRules },
	{ id: 'delegator', name: 'Delegator', rules: delegatorRules },
	{ id: 'admin', name: 'Admin', rules: adminRules },
];
const supportProfile: ScriptPermissionProfile = {
	id: supportId,
	name: 'Support',
	rules: supportRules,
};
const triageProfile: ScriptPermissionProfile = { id: triageId, name: 'Triage', rules: triageRules };

function makeSnapshot(
	overrides: Partial<WorkspaceScriptPolicySnapshot> = {},
): WorkspaceScriptPolicySnapshot {
	const resolvedScriptDefaults = overrides.resolvedScriptDefaults ?? userRules;
	return {
		policyRevision: 'rev-1',
		scriptsEnabled: true,
		scriptDefaults: { read_chat: resolvedScriptDefaults.read_chat },
		localScriptLimits: { allowWorkspaceReads: true },
		cliDefaults: { rules: {}, scope: 'all-executors' },
		masterEnabled: true,
		scriptPolicyConfigured: true,
		builtInProfiles,
		profiles: [supportProfile, triageProfile],
		resolvedScriptDefaults,
		...overrides,
	};
}

function renderEditor(snapshot = makeSnapshot()) {
	const onProfileChange = vi.fn<
		(base: WorkspaceScriptPolicySnapshot, change: ScriptPermissionProfileChange) => Promise<void>
	>(async () => undefined);
	const onApply = vi.fn<
		(base: WorkspaceScriptPolicySnapshot, rules: ScriptProfileRules) => Promise<void>
	>(async () => undefined);
	const onDirty = vi.fn<(dirty: boolean) => void>();
	const result = render(ScriptProfilesEditor, {
		snapshot,
		onProfileChange,
		onApply,
		onDirty,
	});
	return { ...result, onProfileChange, onApply, onDirty };
}

describe('ScriptProfilesEditor', () => {
	it('shows the applied copy and previews the selected profile rules', async () => {
		renderEditor();
		expect(screen.getByText('User (applied copy)')).toBeTruthy();
		expect(screen.getByRole('heading', { name: 'User' })).toBeTruthy();
		expect(screen.getByText('Read and save script state')).toBeTruthy();
		expect(screen.getByText('Read chat')).toBeTruthy();
		const viewRules = screen.getByRole('button', { name: 'View rules' });
		expect(viewRules.getAttribute('aria-expanded')).toBe('false');
		expect(screen.getAllByText('Read chat')).toHaveLength(1);
		await fireEvent.click(viewRules);
		expect(screen.getByRole('button', { name: 'Hide rules' }).getAttribute('aria-expanded')).toBe(
			'true',
		);
		expect(screen.getAllByText('Read chat')).toHaveLength(2);
	});

	it('lets adjacent maximum-length profile buttons grow with their wrapped labels', async () => {
		const profiles = [
			{ ...supportProfile, name: 'W'.repeat(64) },
			{ ...triageProfile, name: 'M'.repeat(64) },
		];
		renderEditor(makeSnapshot({ profiles }));
		for (const { name } of profiles) {
			const button = screen.getByRole('button', { name });
			expect(Array.from(button.classList)).toEqual(
				expect.arrayContaining([
					'h-auto',
					'min-w-0',
					'max-w-full',
					'whitespace-normal',
					'wrap-anywhere',
				]),
			);
			expect(button.classList.contains('h-8')).toBe(false);
			await fireEvent.click(button);
			expect(button.getAttribute('aria-pressed')).toBe('true');
		}
	});

	it('describes multiple profile matches and Custom defaults', async () => {
		const duplicate: ScriptPermissionProfile = {
			id: '22222222-2222-4222-8222-222222222222',
			name: 'User copy',
			rules: userRules,
		};
		const { rerender } = renderEditor();
		await rerender({
			snapshot: makeSnapshot({ profiles: [supportProfile, triageProfile, duplicate] }),
			onProfileChange: vi.fn(),
			onApply: vi.fn(),
		});
		expect(screen.getByText('Matches multiple profiles. User, User copy')).toBeTruthy();
		await rerender({
			snapshot: makeSnapshot({ resolvedScriptDefaults: rules({ chat_id: 'ask' }) }),
			onProfileChange: vi.fn(),
			onApply: vi.fn(),
		});
		expect(screen.getByText('Custom')).toBeTruthy();
		expect(
			screen.getByText('The applied workspace defaults do not match any profile.'),
		).toBeTruthy();
	});

	it('keeps built-in profiles fixed and offers duplication', async () => {
		renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Read-only' }));
		expect(screen.getByRole('heading', { name: 'Read-only' })).toBeTruthy();
		expect(
			screen.getByText('Built-in profiles are fixed. Duplicate this profile to change its rules.'),
		).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Edit rules' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Delete' })).toBeNull();
		expect(screen.getByRole('button', { name: 'Duplicate' })).toBeTruthy();
	});

	it('duplicates a profile with a new ID and saves only that template', async () => {
		const { onProfileChange, onApply, onDirty } = renderEditor();
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
		await fireEvent.click(screen.getByRole('button', { name: 'Read-only' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Duplicate' }));
		expect(screen.getByRole('heading', { name: 'New profile' })).toBeTruthy();
		const name = screen.getByRole('textbox', { name: 'Profile name' }) as HTMLInputElement;
		expect(name.value).toBe('Read-only copy');
		expect(screen.getByText('Unsaved changes')).toBeTruthy();
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(true));
		await fireEvent.click(screen.getByRole('button', { name: 'Save profile' }));
		await waitFor(() => expect(onProfileChange).toHaveBeenCalledOnce());
		const [base, change] = onProfileChange.mock.calls[0]!;
		expect(base.policyRevision).toBe('rev-1');
		expect(change.kind).toBe('create');
		if (change.kind !== 'create') throw new Error('expected create');
		expect(change.profile.id).toMatch(
			/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/,
		);
		expect(change.profile.id).not.toBe('read-only');
		expect(change.profile.name).toBe('Read-only copy');
		expect(change.profile.rules).toEqual(readOnlyRules);
		expect(onApply).not.toHaveBeenCalled();
		await waitFor(() => expect(onDirty).toHaveBeenLastCalledWith(false));
		expect(screen.queryByRole('heading', { name: 'New profile' })).toBeNull();
	});

	it('starts a new profile from the displayed complete rules', async () => {
		const { onProfileChange } = renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'New profile' }));
		expect((screen.getByRole('textbox', { name: 'Profile name' }) as HTMLInputElement).value).toBe(
			'New profile',
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Save profile' }));
		await waitFor(() => expect(onProfileChange).toHaveBeenCalledOnce());
		const [, change] = onProfileChange.mock.calls[0]!;
		expect(change.kind).toBe('create');
		if (change.kind !== 'create') throw new Error('expected create');
		expect(change.profile.rules).toEqual(supportRules);
	});

	async function loseCreateReply() {
		const { rerender, onProfileChange, onApply, onDirty } = renderEditor();
		const review = async (profile: ScriptPermissionProfile) => {
			const snapshot = makeSnapshot({ policyRevision: 'rev-2', profiles: [profile] });
			await rerender({ snapshot, onProfileChange, onApply, onDirty });
			return snapshot;
		};
		onProfileChange.mockImplementationOnce(async (_, change) => {
			if (change.kind !== 'create') throw new Error('expected create');
			await review(change.profile);
			throw new Error('Reply lost');
		});
		await fireEvent.click(screen.getByRole('button', { name: 'New profile' }));
		const save = screen.getByRole('button', { name: 'Save profile' });
		await fireEvent.click(save);
		await screen.findByText('Reply lost');
		const [, change] = onProfileChange.mock.calls[0]!;
		if (change.kind !== 'create') throw new Error('expected create');
		return { review, save, submitted: change.profile, onProfileChange, onDirty };
	}

	it('recognizes a confirmed create only after review without replaying it', async () => {
		const { review, submitted, onProfileChange, onDirty } = await loseCreateReply();
		expect(screen.getByLabelText('Profile name')).toBeTruthy();
		await review({ ...submitted, rules: { ...submitted.rules } });
		expect(screen.queryByLabelText('Profile name')).toBeNull();
		expect(onDirty).toHaveBeenLastCalledWith(false);
		expect(onProfileChange).toHaveBeenCalledOnce();
	});

	it('retains edits after a lost create reply for an explicit update', async () => {
		const { review, submitted, save, onProfileChange } = await loseCreateReply();
		await fireEvent.input(screen.getByLabelText('Profile name'), { target: { value: 'Desk' } });
		const row = document.querySelector<HTMLElement>('fieldset[data-rule="read_chat"]')!;
		await fireEvent.click(within(row).getByRole('radio', { name: 'Deny' }));
		const reviewed = await review(submitted);
		expect(onProfileChange).toHaveBeenCalledOnce();
		await fireEvent.click(save);
		expect(onProfileChange).toHaveBeenLastCalledWith(reviewed, {
			kind: 'update',
			profile: { ...submitted, name: 'Desk', rules: { ...submitted.rules, read_chat: 'deny' } },
		});
	});

	it.each([{ name: 'Different' }, { rules: adminRules }, { id: supportId }])(
		'keeps a conflicting create draft without overwriting a saved profile %#',
		async (difference) => {
			const { review, submitted, save, onProfileChange } = await loseCreateReply();
			await review({ ...submitted, ...difference });
			expect(screen.getByLabelText('Profile name')).toBeTruthy();
			expect((save as HTMLButtonElement).disabled).toBe(true);
			await fireEvent.click(save);
			expect(onProfileChange).toHaveBeenCalledOnce();
		},
	);

	it('edits a custom profile name and rule values with validation', async () => {
		const { onProfileChange } = renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Edit rules' }));
		const name = screen.getByRole('textbox', { name: 'Profile name' }) as HTMLInputElement;
		expect(name.value).toBe('Support');
		const save = screen.getByRole('button', { name: 'Save profile' }) as HTMLButtonElement;
		expect(save.disabled).toBe(true);
		await fireEvent.input(name, { target: { value: '   ' } });
		expect(screen.getByText('Enter a profile name.')).toBeTruthy();
		expect(save.disabled).toBe(true);
		await fireEvent.input(name, { target: { value: 'User' } });
		expect(screen.getByText('Built-in profile names are reserved.')).toBeTruthy();
		await fireEvent.input(name, { target: { value: 'triage' } });
		expect(screen.getByText('Another profile already uses this name.')).toBeTruthy();
		await fireEvent.input(name, { target: { value: 'Support desk' } });
		expect(screen.queryByText('Another profile already uses this name.')).toBeNull();
		const readChat = document.querySelector<HTMLElement>('fieldset[data-rule="read_chat"]');
		expect(readChat).toBeTruthy();
		await fireEvent.click(within(readChat!).getByRole('radio', { name: 'Deny' }));
		expect(save.disabled).toBe(false);
		await fireEvent.click(save);
		await waitFor(() => expect(onProfileChange).toHaveBeenCalledOnce());
		const [base, change] = onProfileChange.mock.calls[0]!;
		expect(base.policyRevision).toBe('rev-1');
		expect(change).toEqual({
			kind: 'update',
			profile: {
				id: supportId,
				name: 'Support desk',
				rules: { ...supportRules, read_chat: 'deny' },
			},
		});
	});

	it('applies one bulk rule patch to the draft', async () => {
		const { onProfileChange } = renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Edit rules' }));
		const summaries = screen.getAllByText('This chat (3)');
		const group = summaries[0]!.closest('details');
		expect(group).toBeTruthy();
		const allow = within(group!).getByRole('button', { name: 'Allow (2)' });
		await fireEvent.click(allow);
		await fireEvent.click(screen.getByRole('button', { name: 'Save profile' }));
		await waitFor(() => expect(onProfileChange).toHaveBeenCalledOnce());
		const [, change] = onProfileChange.mock.calls[0]!;
		expect(change.kind).toBe('update');
		if (change.kind !== 'update') throw new Error('expected update');
		expect(change.profile.rules).toEqual({ ...supportRules, persist: 'allow', add_row: 'allow' });
	});

	it('confirms deleting a custom profile without changing applied copies', async () => {
		const { onProfileChange, onApply } = renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
		let dialog = await screen.findByRole('dialog');
		expect(within(dialog).getByRole('heading', { name: 'Delete profile' })).toBeTruthy();
		expect(
			within(dialog).getByText(
				'Delete Support? Applied workspace defaults and chats keep their current rules.',
			),
		).toBeTruthy();
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onProfileChange).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
		dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Delete profile' }));
		await waitFor(() => expect(onProfileChange).toHaveBeenCalledOnce());
		expect(onProfileChange).toHaveBeenCalledWith(makeSnapshot(), { kind: 'delete', id: supportId });
		expect(onApply).not.toHaveBeenCalled();
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('shows the diff, affected scope and automation implications before applying defaults', async () => {
		const { onApply } = renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Set as workspace default' }));
		const dialog = await screen.findByRole('dialog');
		expect(within(dialog).getByText('Set workspace default')).toBeTruthy();
		expect(
			within(dialog).getByText('Use Support as the workspace default for script permissions.'),
		).toBeTruthy();
		expect(within(dialog).getByText('Additions')).toBeTruthy();
		expect(within(dialog).getByText('Read chat moves from Ask to Allow')).toBeTruthy();
		expect(within(dialog).getByText('Restrictions')).toBeTruthy();
		expect(
			within(dialog).getByText('Read and save script state moves from Allow to Deny'),
		).toBeTruthy();
		expect(
			within(dialog).getByText(
				'Some changes allow actions that the current workspace default restricts.',
			),
		).toBeTruthy();
		expect(
			within(dialog).getByText(
				'The new default affects Global chats, Auto-allow Ask chats and inherited Custom rules. Explicit Custom overrides stay unchanged.',
			),
		).toBeTruthy();
		expect(
			within(dialog).getByText(
				'Auto-allow Ask converts Ask to Allow before unattended restrictions apply. Changing Deny to Ask may let scheduled prompts or unattended child turns read data without approval.',
			),
		).toBeTruthy();
		expect(
			within(dialog).getByText(
				'Workspace master controls, executor limits and turn restrictions still apply.',
			),
		).toBeTruthy();
		expect(
			within(dialog).queryByText(
				'Applying this profile completes script setup and permanently replaces the legacy agent command category switches, even when scripts stay off.',
			),
		).toBeNull();
		expect(onApply).not.toHaveBeenCalled();
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(onApply).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Set as workspace default' }));
		const reopened = await screen.findByRole('dialog');
		await fireEvent.click(within(reopened).getByRole('button', { name: 'Save workspace default' }));
		await waitFor(() => expect(onApply).toHaveBeenCalledOnce());
		expect(onApply).toHaveBeenCalledWith(makeSnapshot(), supportRules);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('shows no changes for an exact match and warns on first apply', async () => {
		const { rerender, onApply } = renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Set as workspace default' }));
		let dialog = await screen.findByRole('dialog');
		expect(
			within(dialog).getByText('These rules match the current workspace default.'),
		).toBeTruthy();
		expect(within(dialog).queryByText('Additions')).toBeNull();
		expect(within(dialog).queryByText('Restrictions')).toBeNull();
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await rerender({
			snapshot: makeSnapshot({ scriptPolicyConfigured: false }),
			onProfileChange: vi.fn(),
			onApply,
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Set as workspace default' }));
		dialog = await screen.findByRole('dialog');
		expect(
			within(dialog).getByText(
				'Applying this profile completes script setup and permanently replaces the legacy agent command category switches, even when scripts stay off.',
			),
		).toBeTruthy();
	});

	it('keeps the captured draft base and draft values after a save conflict', async () => {
		const { rerender, onProfileChange } = renderEditor();
		onProfileChange.mockRejectedValueOnce(new Error('Workspace policy changed'));
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Edit rules' }));
		const name = screen.getByRole('textbox', { name: 'Profile name' });
		await fireEvent.input(name, { target: { value: 'Support desk' } });
		await rerender({
			snapshot: makeSnapshot({ policyRevision: 'rev-2' }),
			onProfileChange,
			onApply: vi.fn(),
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Save profile' }));
		await screen.findByText('Workspace policy changed');
		expect((screen.getByRole('textbox', { name: 'Profile name' }) as HTMLInputElement).value).toBe(
			'Support desk',
		);
		expect(screen.getByRole('heading', { name: 'Edit profile' })).toBeTruthy();
		expect(onProfileChange.mock.calls[0]![0].policyRevision).toBe('rev-1');
	});

	it('merges only edited fields after conflict review and waits for another save', async () => {
		const { rerender, onProfileChange, onApply } = renderEditor();
		const latest = makeSnapshot({
			policyRevision: 'rev-2',
			profiles: [
				{
					...supportProfile,
					name: 'Help',
					rules: { ...supportRules, read_chat: 'ask', persist: 'allow' },
				},
			],
		});
		onProfileChange.mockImplementationOnce(async () => {
			await rerender({ snapshot: latest, onProfileChange, onApply });
			throw new Error('Workspace policy changed');
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Edit rules' }));
		await fireEvent.input(screen.getByLabelText('Profile name'), { target: { value: 'Desk' } });
		const row = document.querySelector<HTMLElement>('fieldset[data-rule="read_chat"]')!;
		await fireEvent.click(within(row).getByRole('radio', { name: 'Deny' }));
		const save = screen.getByRole('button', { name: 'Save profile' });
		await fireEvent.click(save);
		await screen.findByText('Workspace policy changed');
		const reviewed = { ...latest, policyRevision: 'rev-3' };
		await rerender({ snapshot: reviewed, onProfileChange, onApply });
		expect(screen.getByText(/Profile name: Help, Read chat: Ask/)).toBeTruthy();
		expect(onProfileChange).toHaveBeenCalledOnce();
		await fireEvent.click(save);
		expect(onProfileChange).toHaveBeenLastCalledWith(reviewed, {
			kind: 'update',
			profile: {
				id: supportId,
				name: 'Desk',
				rules: { ...supportRules, read_chat: 'deny', persist: 'allow' },
			},
		});
	});

	it('retains a deleted draft without allowing an update', async () => {
		const { rerender, onProfileChange, onApply } = renderEditor();
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Edit rules' }));
		await fireEvent.input(screen.getByLabelText('Profile name'), { target: { value: 'Desk' } });
		await rerender({ snapshot: makeSnapshot({ profiles: [] }), onProfileChange, onApply });
		expect(screen.getByText(/This profile was deleted/)).toBeTruthy();
		expect(screen.getByDisplayValue('Desk')).toBeTruthy();
		expect(
			(screen.getByRole('button', { name: 'Save profile' }) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(onProfileChange).not.toHaveBeenCalled();
	});

	it('expands unmatched installed rules separately from the Read-only preview', async () => {
		const { rerender, onProfileChange, onApply } = renderEditor();
		const snapshot = makeSnapshot({ resolvedScriptDefaults: rules({ read_chat: 'allow' }) });
		await rerender({ snapshot, focusRule: 'read_chat', onProfileChange, onApply });
		await rerender({ snapshot, onProfileChange, onApply, focusRule: undefined });
		const installed = document.querySelector(
			'[data-permission-installed] [data-profile-rule="read_chat"]',
		);
		expect(installed?.textContent).toContain('Allow');
		expect(
			document.querySelector('section[aria-labelledby$="-profile"] [data-profile-rule="read_chat"]')
				?.textContent,
		).toContain('Deny');
	});

	it('keeps the apply dialog open with an error when the save fails', async () => {
		const { onApply } = renderEditor();
		onApply.mockRejectedValueOnce(new Error('Workspace policy changed'));
		await fireEvent.click(screen.getByRole('button', { name: 'Set as workspace default' }));
		const dialog = await screen.findByRole('dialog');
		const save = within(dialog).getByRole('button', { name: 'Save workspace default' });
		await fireEvent.click(save);
		await within(dialog).findByText('Workspace policy changed');
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect(
			(within(dialog).getByRole('button', { name: 'Save workspace default' }) as HTMLButtonElement)
				.disabled,
		).toBe(false);
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Save workspace default' }));
		await waitFor(() => expect(onApply).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('keeps the delete dialog open when deletion fails', async () => {
		const { onProfileChange } = renderEditor();
		onProfileChange.mockRejectedValueOnce(new Error('Profile changed'));
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
		const dialog = await screen.findByRole('dialog');
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Delete profile' }));
		await within(dialog).findByText('Profile changed');
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect(onProfileChange).toHaveBeenCalledOnce();
	});

	it('forwards focus and review requests to the draft rule editor', async () => {
		const onReviewRule = vi.fn();
		render(ScriptProfilesEditor, {
			snapshot: makeSnapshot(),
			focusRule: 'read_chat',
			reviewRules: ['read_chat'],
			onReviewRule,
			onProfileChange: vi.fn(),
			onApply: vi.fn(),
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Support' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Edit rules' }));
		await waitFor(() => {
			const fieldset = document.querySelector('fieldset[data-rule="read_chat"]');
			expect(fieldset?.contains(document.activeElement)).toBe(true);
		});
		const review = within(document.querySelector('form')!).getByRole('button', {
			name: 'Review limit for Read chat',
		});
		await fireEvent.click(review);
		expect(onReviewRule).toHaveBeenCalledExactlyOnceWith('read_chat');
	});

	it('opens the blocked read limit from search-expanded installed defaults', async () => {
		const onReviewRule = vi.fn();
		render(ScriptProfilesEditor, {
			snapshot: makeSnapshot({ resolvedScriptDefaults: rules({ read_chat: 'allow' }) }),
			focusRule: 'read_chat',
			reviewRules: ['read_chat'],
			onReviewRule,
			onProfileChange: vi.fn(),
			onApply: vi.fn(),
		});
		const installed = document.querySelector<HTMLElement>('[data-permission-installed]')!;
		await fireEvent.click(
			within(installed).getByRole('button', { name: 'Review limit for Read chat' }),
		);
		expect(onReviewRule).toHaveBeenCalledExactlyOnceWith('read_chat');
	});

	it('exposes review links for requested rules in the preview', async () => {
		const onReviewRule = vi.fn();
		render(ScriptProfilesEditor, {
			snapshot: makeSnapshot(),
			reviewRules: ['read_chat'],
			onReviewRule,
			onProfileChange: vi.fn(),
			onApply: vi.fn(),
		});
		const preview = document.querySelector<HTMLElement>('section[aria-labelledby$="-profile"]')!;
		expect(preview.querySelector('[data-profile-rule="read_chat"]')?.getAttribute('tabindex')).toBe(
			'-1',
		);
		const review = within(preview).getByRole('button', { name: 'Review limit for Read chat' });
		await fireEvent.click(review);
		expect(onReviewRule).toHaveBeenCalledExactlyOnceWith('read_chat');
	});

	it('disables profile mutations while the parent serializes writes', async () => {
		render(ScriptProfilesEditor, {
			snapshot: makeSnapshot(),
			disabled: true,
			onProfileChange: vi.fn(),
			onApply: vi.fn(),
		});
		for (const name of [
			'Read-only',
			'User',
			'Support',
			'New profile',
			'Duplicate',
			'Set as workspace default',
		]) {
			expect((screen.getByRole('button', { name }) as HTMLButtonElement).disabled).toBe(true);
		}
		expect((screen.getByRole('button', { name: 'View rules' }) as HTMLButtonElement).disabled).toBe(
			false,
		);
	});
});
