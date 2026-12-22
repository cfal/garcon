import { beforeEach, expect, it, vi } from 'vitest';
import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	cliPreset,
	type ExecutorScriptPolicySnapshot,
	type SetChatScriptPermissionsRequest,
	type SetExecutorScriptPermissionsRequest,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import { apiGet, apiPost, apiPut } from '../client.js';
import {
	decideScriptApproval,
	getChatScriptPolicy,
	getExecutorScriptPolicy,
	getWorkspaceScriptPolicy,
	revokeScriptGrant,
	setChatScriptPermissions,
	setExecutorScriptPermissions,
	setWorkspaceScriptPermissions,
} from '../script-permissions.js';

vi.mock('../client.js', () => ({ apiGet: vi.fn(), apiPost: vi.fn(), apiPut: vi.fn() }));

const target = {
	chatId: '1700000000000001',
	transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
	agentOwnershipEpoch: 'epoch-1',
	policyRevision: 'revised',
};
const row = {
	...target,
	chatScriptPermissions: { mode: 'custom' as const, rules: { read_chat: 'deny' as const } },
	ceiling: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: 'allow' }])),
	effective: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: 'deny' }])),
	approval: null,
	sessionGrants: [],
	activities: [],
};

const chatWrite: SetChatScriptPermissionsRequest = {
	...target,
	chatScriptPermissions: row.chatScriptPermissions,
};

const executorId = '00000000-0000-4000-8000-000000000001';

const workspace: WorkspaceScriptPolicySnapshot = {
	policyRevision: 'revision-1',
	localScript: { scope: 'this-executor', rules: scriptPreset('privileged') },
	initialScript: { scope: 'this-executor', rules: scriptPreset('privileged') },
	initialCli: { scope: 'this-executor', rules: cliPreset('off') },
};
const executorWrite: SetExecutorScriptPermissionsRequest = {
	policyRevision: 'revision-1',
	script: workspace.initialScript,
	cliPermissions: { mode: 'custom', ...workspace.initialCli },
	allowExecutorManagement: false,
};
const executor: ExecutorScriptPolicySnapshot = {
	...executorWrite,
	executorId,
	effectiveCliPermissions: {
		rules: cliPreset('off'),
		scope: 'this-executor',
		allowsManagement: false,
	},
};
beforeEach(() => vi.clearAllMocks());
it('round trips both workspace policies and rejects incomplete rules', async () => {
	const { signal } = new AbortController();
	vi.mocked(apiGet).mockResolvedValueOnce(workspace);
	vi.mocked(apiPut)
		.mockResolvedValueOnce(workspace)
		.mockResolvedValueOnce({ ...workspace, localScript: {} });
	await expect(getWorkspaceScriptPolicy(signal)).resolves.toEqual(workspace);
	await expect(setWorkspaceScriptPermissions(workspace, signal)).resolves.toEqual(workspace);
	expect(apiPut).toHaveBeenCalledExactlyOnceWith(
		'/api/v1/script-permissions/workspace',
		workspace,
		{ signal },
	);
	await expect(setWorkspaceScriptPermissions(workspace, signal)).rejects.toThrow();
});
it('sends captured identities and carries the caller abort signal on all chat operations', async () => {
	vi.mocked(apiGet).mockResolvedValue(row);
	vi.mocked(apiPut).mockResolvedValue(row);
	vi.mocked(apiPost).mockResolvedValue(row);
	const { signal } = new AbortController();
	const policy = '/api/v1/chats/script-permissions';
	const decision = { chatId: target.chatId, approvalId: 'request-1', decision: 'deny' as const };
	const revoke = { chatId: target.chatId, grantId: 'grant-1' };
	await getChatScriptPolicy(target.chatId, signal);
	await setChatScriptPermissions(chatWrite, signal);
	await decideScriptApproval(decision, signal);
	await revokeScriptGrant(revoke, signal);
	expect(apiGet).toHaveBeenCalledExactlyOnceWith(`${policy}?chatId=${target.chatId}`, { signal });
	expect(apiPut).toHaveBeenCalledExactlyOnceWith(policy, chatWrite, { signal });
	expect(vi.mocked(apiPost).mock.calls).toEqual([
		[`${policy}/decision`, decision, { signal }],
		[`${policy}/revoke`, revoke, { signal }],
	]);
});

it('rejects a chat policy save reply with an invalid ceiling', async () => {
	const { signal } = new AbortController();
	vi.mocked(apiPut).mockResolvedValueOnce({ ...row, ceiling: {} });
	await expect(setChatScriptPermissions(chatWrite, signal)).rejects.toThrow(
		'Invalid script permission snapshot',
	);
});

it('round-trips a revision-checked policy at the exact remote executor URL', async () => {
	const { signal } = new AbortController();
	const saved = { ...executor, policyRevision: 'executor-2' };
	vi.mocked(apiGet).mockResolvedValueOnce(executor);
	vi.mocked(apiPut).mockResolvedValueOnce(saved);
	const url = `/api/v1/script-permissions/executors/${executorId}`;
	await expect(getExecutorScriptPolicy(executorId, signal)).resolves.toEqual(executor);
	await expect(setExecutorScriptPermissions(executorId, executorWrite, signal)).resolves.toEqual(
		saved,
	);
	expect(apiGet).toHaveBeenCalledExactlyOnceWith(url, { signal });
	expect(apiPut).toHaveBeenCalledExactlyOnceWith(url, executorWrite, { signal });
});

it.each(['local', '../synthetic', ''])(
	'rejects executor ID %j before making either request',
	async (id) => {
		const { signal } = new AbortController();
		await expect(getExecutorScriptPolicy(id, signal)).rejects.toThrow('Invalid remote executor');
		await expect(setExecutorScriptPermissions(id, executorWrite, signal)).rejects.toThrow(
			'Invalid remote executor',
		);
		expect(apiGet).not.toHaveBeenCalled();
		expect(apiPut).not.toHaveBeenCalled();
	},
);

it.each([
	{ ...executor, executorId: '00000000-0000-4000-8000-000000000002' },
	{ ...executor, effectiveCliPermissions: { ...executor.effectiveCliPermissions, rules: {} } },
])(
	'refuses executor replies with wrong identity or incomplete effective permissions',
	async (response) => {
		const { signal } = new AbortController();
		vi.mocked(apiGet).mockResolvedValueOnce(response);
		vi.mocked(apiPut).mockResolvedValueOnce(response);
		await expect(getExecutorScriptPolicy(executorId, signal)).rejects.toThrow(
			'Invalid executor permission snapshot',
		);
		await expect(setExecutorScriptPermissions(executorId, executorWrite, signal)).rejects.toThrow(
			'Invalid executor permission snapshot',
		);
	},
);
