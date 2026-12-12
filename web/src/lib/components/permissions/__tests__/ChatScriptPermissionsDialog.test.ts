import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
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
};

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
