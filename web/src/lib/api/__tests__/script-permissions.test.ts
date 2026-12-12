import { beforeEach, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
import { apiGet, apiPost, apiPut } from '../client.js';
import { decideScriptApproval, getChatScriptPolicy, revokeScriptGrant, setChatScriptPermissions } from '../script-permissions.js';

vi.mock('../client.js', () => ({ apiGet: vi.fn(), apiPost: vi.fn(), apiPut: vi.fn() }));

const target = {
	chatId: '1700000000000001',
	transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
	agentOwnershipEpoch: 'epoch-1',
	policyRevision: 'revised',
};
const row = {
	...target,
	scriptPermissions: { mode: 'off' },
	effective: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [
		key, { value: 'deny', globalValue: SCRIPT_PERMISSION_BUILT_INS[key] },
	])),
	approval: null,
	sessionGrants: [],
};
beforeEach(() => vi.resetAllMocks());

it('sends captured identities and carries the caller abort signal on all chat operations', async () => {
	vi.mocked(apiGet).mockResolvedValue(row);
	vi.mocked(apiPut).mockResolvedValue(row);
	vi.mocked(apiPost).mockResolvedValue(row);
	const { signal } = new AbortController();
	const policy = '/api/v1/chats/script-permissions';
	const write = { ...target, scriptPermissions: { mode: 'off' as const } };
	const decision = { chatId: target.chatId, approvalId: 'request-1', decision: 'deny' as const };
	const revoke = { chatId: target.chatId, grantId: 'grant-1' };
	await getChatScriptPolicy(target.chatId, signal);
	await setChatScriptPermissions(write, signal);
	await decideScriptApproval(decision, signal);
	await revokeScriptGrant(revoke, signal);
	expect(apiGet).toHaveBeenCalledExactlyOnceWith(`${policy}?chatId=${target.chatId}`, { signal });
	expect(apiPut).toHaveBeenCalledExactlyOnceWith(policy, write, { signal });
	expect(vi.mocked(apiPost).mock.calls).toEqual([
		[`${policy}/decision`, decision, { signal }],
		[`${policy}/revoke`, revoke, { signal }],
	]);
});

it('rejects a response missing the scoped policy instead of assuming it saved', async () => {
	vi.mocked(apiPut).mockResolvedValueOnce({ success: true });
	await expect(setChatScriptPermissions(
		{ ...target, scriptPermissions: { mode: 'off' } },
		new AbortController().signal,
	)).rejects.toThrow('Invalid script permission snapshot');
});

it('accepts null only for reads and saves of chat policy', async () => {
	const snapshot = { ...row, transcriptViewId: null };
	vi.mocked(apiGet).mockResolvedValue(snapshot);
	vi.mocked(apiPut).mockResolvedValue(snapshot);
	vi.mocked(apiPost).mockResolvedValue(snapshot);
	const { signal } = new AbortController();
	const write = { ...target, transcriptViewId: null, scriptPermissions: { mode: 'off' as const } };
	await expect(getChatScriptPolicy(target.chatId, signal)).resolves.toEqual(snapshot);
	await expect(setChatScriptPermissions(write, signal)).resolves.toEqual(snapshot);
	expect(apiPut).toHaveBeenCalledExactlyOnceWith('/api/v1/chats/script-permissions', write, { signal });
	await expect(decideScriptApproval({
		chatId: target.chatId, approvalId: 'request-1', decision: 'deny',
	}, signal)).rejects.toThrow('Invalid live script approval snapshot');
	await expect(revokeScriptGrant({
		chatId: target.chatId, grantId: 'grant-1',
	}, signal)).rejects.toThrow('Invalid live script approval snapshot');
});
