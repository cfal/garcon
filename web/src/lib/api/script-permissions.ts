import {
	type ChatScriptPolicySnapshot,
	type DecideScriptApprovalRequest,
	type RevokeScriptGrantRequest,
	type SetChatScriptPermissionsRequest,
} from '$shared/script-permissions';
import { parseChatScriptPolicySnapshot } from '$shared/script-permission-parsing';
import { apiGet, apiPost, apiPut } from './client.js';

const policyUrl = '/api/v1/chats/script-permissions';

function requireSnapshot(value: unknown): ChatScriptPolicySnapshot {
	const snapshot = parseChatScriptPolicySnapshot(value);
	if (!snapshot) throw new Error('Invalid script permission snapshot');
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
	return requireSnapshot(await apiPost<unknown>(`${policyUrl}/decision`, request, { signal }));
}

export async function revokeScriptGrant(
	request: RevokeScriptGrantRequest,
	signal: AbortSignal,
): Promise<ChatScriptPolicySnapshot> {
	return requireSnapshot(await apiPost<unknown>(`${policyUrl}/revoke`, request, { signal }));
}
