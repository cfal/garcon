import {
	type ChatScriptPolicySnapshot,
	type DecideScriptApprovalRequest,
	type ExecutorScriptPolicySnapshot,
	type RevokeScriptGrantRequest,
	type SetChatScriptPermissionsRequest,
	type SetExecutorScriptPermissionsRequest,
	type SetScriptPermissionProfileRequest,
	type SetWorkspaceScriptPermissionsRequest,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';
import {
	parseChatScriptPolicySnapshot,
	parseExecutorScriptPolicySnapshot,
	parseWorkspaceScriptPolicySnapshot,
} from '$shared/script-permission-parsing';
import { isRemoteExecutorId } from '$shared/executors';
import { apiGet, apiPost, apiPut } from './client.js';

const policyUrl = '/api/v1/chats/script-permissions';

function requireSnapshot(value: unknown): ChatScriptPolicySnapshot {
	const snapshot = parseChatScriptPolicySnapshot(value);
	if (!snapshot) throw new Error('Invalid script permission snapshot');
	return snapshot;
}

function requireLiveSnapshot(value: unknown): ChatScriptPolicySnapshot {
	const snapshot = requireSnapshot(value);
	if (snapshot.transcriptViewId === null) throw new Error('Invalid live script approval snapshot');
	return snapshot;
}

export async function getChatScriptPolicy(chatId: string, signal: AbortSignal): Promise<ChatScriptPolicySnapshot> {
	return requireSnapshot(await apiGet<unknown>(`${policyUrl}?${new URLSearchParams({ chatId })}`, { signal }));
}

export async function setChatScriptPermissions(
	request: SetChatScriptPermissionsRequest,
	signal: AbortSignal,
): Promise<ChatScriptPolicySnapshot> {
	return requireSnapshot(await apiPut<unknown>(policyUrl, request, { signal }));
}

export async function decideScriptApproval(
	request: DecideScriptApprovalRequest,
	signal: AbortSignal,
): Promise<ChatScriptPolicySnapshot> {
	return requireLiveSnapshot(await apiPost<unknown>(`${policyUrl}/decision`, request, { signal }));
}

export async function revokeScriptGrant(
	request: RevokeScriptGrantRequest,
	signal: AbortSignal,
): Promise<ChatScriptPolicySnapshot> {
	return requireLiveSnapshot(await apiPost<unknown>(`${policyUrl}/revoke`, request, { signal }));
}

const workspaceUrl = '/api/v1/script-permissions/workspace';

function requireWorkspace(value: unknown): WorkspaceScriptPolicySnapshot {
	const snapshot = parseWorkspaceScriptPolicySnapshot(value);
	if (!snapshot) throw new Error('Invalid workspace script permission snapshot');
	return snapshot;
}

export async function getWorkspaceScriptPolicy(signal: AbortSignal): Promise<WorkspaceScriptPolicySnapshot> {
	return requireWorkspace(await apiGet<unknown>(workspaceUrl, { signal }));
}

export async function setWorkspaceScriptPermissions(
	request: SetWorkspaceScriptPermissionsRequest,
	signal: AbortSignal,
): Promise<WorkspaceScriptPolicySnapshot> {
	return requireWorkspace(await apiPut<unknown>(workspaceUrl, request, { signal }));
}

export async function setScriptPermissionProfile(
	request: SetScriptPermissionProfileRequest,
	signal: AbortSignal,
): Promise<WorkspaceScriptPolicySnapshot> {
	return requireWorkspace(await apiPut<unknown>(`${workspaceUrl}/profile`, request, { signal }));
}

function executorUrl(executorId: string): string {
	if (!isRemoteExecutorId(executorId)) throw new Error('Invalid remote executor');
	return `/api/v1/script-permissions/executors/${encodeURIComponent(executorId)}`;
}

function requireExecutor(value: unknown, executorId: string): ExecutorScriptPolicySnapshot {
	const snapshot = parseExecutorScriptPolicySnapshot(value);
	if (!snapshot || snapshot.executorId !== executorId) throw new Error('Invalid executor permission snapshot');
	return snapshot;
}

export async function getExecutorScriptPolicy(
	executorId: string,
	signal: AbortSignal,
): Promise<ExecutorScriptPolicySnapshot> {
	return requireExecutor(await apiGet<unknown>(executorUrl(executorId), { signal }), executorId);
}

export async function setExecutorScriptPermissions(
	executorId: string,
	request: SetExecutorScriptPermissionsRequest,
	signal: AbortSignal,
): Promise<ExecutorScriptPolicySnapshot> {
	return requireExecutor(await apiPut<unknown>(executorUrl(executorId), request, { signal }), executorId);
}
