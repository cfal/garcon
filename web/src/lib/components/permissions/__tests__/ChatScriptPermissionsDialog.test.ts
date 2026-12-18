import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { beforeEach, expect, it, vi } from 'vitest';
import { getChatScriptPolicy, revokeScriptGrant, setChatScriptPermissions } from '$lib/api/script-permissions';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import { SCRIPT_PERMISSION_KEYS, type ChatScriptPolicySnapshot } from '$shared/script-permissions';
import ChatScriptPermissionsDialogTestHost from './ChatScriptPermissionsDialogTestHost.svelte';

vi.mock('$lib/api/script-permissions', () => ({
	getChatScriptPolicy: vi.fn(),
	setChatScriptPermissions: vi.fn(),
	revokeScriptGrant: vi.fn(),
}));

const target = {
	chatId: '1700000000000001',
	transcriptViewId: null,
	agentOwnershipEpoch: 'epoch-1',
};
const snapshot: ChatScriptPolicySnapshot = {
	...target,
	policyRevision: 'revision-one',
	scriptPermissions: { mode: 'global' },
	effective: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [
		key, { value: SCRIPT_PERMISSION_BUILT_INS[key], globalValue: SCRIPT_PERMISSION_BUILT_INS[key] },
	])) as ChatScriptPolicySnapshot['effective'],
	approval: null,
	sessionGrants: [],
	activities: [],
};
const liveTarget = { ...target, transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174' };
const grant = {
	grantId: 'synthetic-grant',
	operation: { summary: 'Read a synthetic transcript', details: ['Synthetic target chat'] },
};
const withGrant = { ...snapshot, ...liveTarget, sessionGrants: [grant] };

beforeEach(() => vi.resetAllMocks());

it('saves a confirmed absent view without any session grant controls', async () => {
	vi.mocked(getChatScriptPolicy).mockResolvedValue(snapshot);
	vi.mocked(setChatScriptPermissions).mockResolvedValue({
		...snapshot, scriptPermissions: { mode: 'off' }, policyRevision: 'revision-two',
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
		...snapshot, transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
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
