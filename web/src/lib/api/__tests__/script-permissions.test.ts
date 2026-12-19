import { beforeEach, expect, it, vi } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import {
	CLI_PERMISSION_KEYS,
	SCRIPT_PERMISSION_KEYS,
	type ExecutorScriptPolicySnapshot,
	type ScriptPermissionProfile,
	type ScriptProfileRules,
	type SetExecutorScriptPermissionsRequest,
	type SetScriptPermissionProfileRequest,
	type SetWorkspaceScriptPermissionsRequest,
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
	setScriptPermissionProfile,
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
	scriptPermissions: { mode: 'off' },
	effective: Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [
		key, { value: 'deny', globalValue: SCRIPT_PERMISSION_BUILT_INS[key] },
	])),
	approval: null,
	sessionGrants: [],
	activities: [],
};

const completeRules = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, 'allow']),
) as ScriptProfileRules;
const builtInProfiles: ScriptPermissionProfile[] = [
	{ id: 'read-only', name: 'Read-only', rules: completeRules },
	{ id: 'user', name: 'User', rules: completeRules },
	{ id: 'delegator', name: 'Delegator', rules: completeRules },
	{ id: 'admin', name: 'Admin', rules: completeRules },
];
const customProfile: ScriptPermissionProfile = {
	id: '00000000-0000-4000-8000-000000000010',
	name: 'Support',
	rules: completeRules,
};
const resolvedScriptDefaults = {
	...completeRules,
	schedule: 'ask',
} satisfies WorkspaceScriptPolicySnapshot['resolvedScriptDefaults'];
const workspace = {
	masterEnabled: true,
	scriptPolicyConfigured: false,
	scriptsEnabled: false,
	scriptDefaults: { schedule: 'ask' },
	localScriptLimits: { allowWorkspaceReads: false },
	cliDefaults: { scope: 'this-executor', rules: { transcripts: 'deny' } },
	policyRevision: 'workspace-1',
	builtInProfiles,
	profiles: [customProfile],
	resolvedScriptDefaults,
} satisfies WorkspaceScriptPolicySnapshot;
const workspaceWrite = {
	policyRevision: workspace.policyRevision,
	configureScriptPolicy: true,
	scriptsEnabled: true,
	scriptDefaults: workspace.scriptDefaults,
	localScriptLimits: workspace.localScriptLimits,
	cliDefaults: workspace.cliDefaults,
} satisfies SetWorkspaceScriptPermissionsRequest;
const profileWrite = {
	policyRevision: workspace.policyRevision,
	change: { kind: 'create', profile: customProfile },
} satisfies SetScriptPermissionProfileRequest;

const executorId = '00000000-0000-4000-8000-000000000001';
const executor = {
	executorId,
	scriptLimits: { allowWorkspaceReads: false },
	cliPermissions: { mode: 'off' },
	effectiveCliPermissions: {
		allowsManagement: false,
		scope: 'this-executor',
		rules: Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, 'deny'])) as
			ExecutorScriptPolicySnapshot['effectiveCliPermissions']['rules'],
	},
	allowExecutorManagement: false,
	policyRevision: 'executor-1',
} satisfies ExecutorScriptPolicySnapshot;
const executorWrite = {
	policyRevision: executor.policyRevision,
	scriptLimits: { allowWorkspaceReads: true },
	cliPermissions: executor.cliPermissions,
	allowExecutorManagement: executor.allowExecutorManagement,
} satisfies SetExecutorScriptPermissionsRequest;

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

it('round-trips workspace policy and sends only writable fields with its revision', async () => {
	const { signal } = new AbortController();
	const saved = { ...workspace, scriptPolicyConfigured: true, scriptsEnabled: true, policyRevision: 'workspace-2' };
	vi.mocked(apiGet).mockResolvedValueOnce(workspace);
	vi.mocked(apiPut).mockResolvedValueOnce(saved);
	const url = '/api/v1/script-permissions/workspace';
	await expect(getWorkspaceScriptPolicy(signal)).resolves.toEqual(workspace);
	await expect(setWorkspaceScriptPermissions(workspaceWrite, signal)).resolves.toEqual(saved);
	expect(apiGet).toHaveBeenCalledExactlyOnceWith(url, { signal });
	expect(apiPut).toHaveBeenCalledExactlyOnceWith(url, workspaceWrite, { signal });
});

it('refuses inconsistent workspace snapshots on both reads and writes', async () => {
	const { signal } = new AbortController();
	const malformed = { ...workspace, scriptsEnabled: true };
	vi.mocked(apiGet).mockResolvedValueOnce(malformed);
	vi.mocked(apiPut).mockResolvedValueOnce(malformed);
	await expect(getWorkspaceScriptPolicy(signal)).rejects.toThrow('Invalid workspace script permission snapshot');
	await expect(setWorkspaceScriptPermissions(workspaceWrite, signal)).rejects.toThrow('Invalid workspace script permission snapshot');
});

it('sends a revision-checked profile change to the workspace profile endpoint', async () => {
	const { signal } = new AbortController();
	const saved = {
		...workspace,
		profiles: [
			...workspace.profiles,
			{ ...customProfile, id: '00000000-0000-4000-8000-000000000011', name: 'Reviewer' },
		],
		policyRevision: 'workspace-2',
	};
	vi.mocked(apiPut).mockResolvedValueOnce(saved);
	const url = '/api/v1/script-permissions/workspace/profile';
	await expect(setScriptPermissionProfile(profileWrite, signal)).resolves.toEqual(saved);
	expect(apiPut).toHaveBeenCalledExactlyOnceWith(url, profileWrite, { signal });
});

it('round-trips update and delete profile changes with their captured revision', async () => {
	const { signal } = new AbortController();
	const update = {
		policyRevision: 'workspace-2',
		change: { kind: 'update', profile: { ...customProfile, name: 'Updated Support' } },
	} satisfies SetScriptPermissionProfileRequest;
	const remove = {
		policyRevision: 'workspace-3',
		change: { kind: 'delete', id: customProfile.id },
	} satisfies SetScriptPermissionProfileRequest;
	const removed = { ...workspace, profiles: [], policyRevision: 'workspace-3' };
	vi.mocked(apiPut).mockResolvedValueOnce(workspace).mockResolvedValueOnce(removed);
	const url = '/api/v1/script-permissions/workspace/profile';
	await expect(setScriptPermissionProfile(update, signal)).resolves.toEqual(workspace);
	await expect(setScriptPermissionProfile(remove, signal)).resolves.toEqual(removed);
	expect(vi.mocked(apiPut).mock.calls).toEqual([
		[url, update, { signal }],
		[url, remove, { signal }],
	]);
});

it('rejects malformed refreshed workspace snapshots after profile changes', async () => {
	const { signal } = new AbortController();
	for (const response of [
		{ ...workspace, builtInProfiles: undefined },
		{ ...workspace, profiles: [{ ...customProfile, name: 'Admin' }] },
		{ ...workspace, resolvedScriptDefaults: { ...workspace.resolvedScriptDefaults, schedule: 'deny' } },
	]) {
		vi.mocked(apiPut).mockResolvedValueOnce(response);
		await expect(setScriptPermissionProfile(profileWrite, signal))
			.rejects.toThrow('Invalid workspace script permission snapshot');
	}
});

it('round-trips a revision-checked policy at the exact remote executor URL', async () => {
	const { signal } = new AbortController();
	const saved = { ...executor, scriptLimits: executorWrite.scriptLimits, policyRevision: 'executor-2' };
	vi.mocked(apiGet).mockResolvedValueOnce(executor);
	vi.mocked(apiPut).mockResolvedValueOnce(saved);
	const url = `/api/v1/script-permissions/executors/${executorId}`;
	await expect(getExecutorScriptPolicy(executorId, signal)).resolves.toEqual(executor);
	await expect(setExecutorScriptPermissions(executorId, executorWrite, signal)).resolves.toEqual(saved);
	expect(apiGet).toHaveBeenCalledExactlyOnceWith(url, { signal });
	expect(apiPut).toHaveBeenCalledExactlyOnceWith(url, executorWrite, { signal });
});

it.each(['local', '../synthetic', ''])('rejects executor ID %j before making either request', async (id) => {
	const { signal } = new AbortController();
	await expect(getExecutorScriptPolicy(id, signal)).rejects.toThrow('Invalid remote executor');
	await expect(setExecutorScriptPermissions(id, executorWrite, signal)).rejects.toThrow('Invalid remote executor');
	expect(apiGet).not.toHaveBeenCalled();
	expect(apiPut).not.toHaveBeenCalled();
});

it.each([
	{ ...executor, executorId: '00000000-0000-4000-8000-000000000002' },
	{ ...executor, effectiveCliPermissions: { ...executor.effectiveCliPermissions, rules: {} } },
])('refuses executor replies with wrong identity or incomplete effective permissions', async (response) => {
	const { signal } = new AbortController();
	vi.mocked(apiGet).mockResolvedValueOnce(response);
	vi.mocked(apiPut).mockResolvedValueOnce(response);
	await expect(getExecutorScriptPolicy(executorId, signal)).rejects.toThrow('Invalid executor permission snapshot');
	await expect(setExecutorScriptPermissions(executorId, executorWrite, signal)).rejects.toThrow('Invalid executor permission snapshot');
});
