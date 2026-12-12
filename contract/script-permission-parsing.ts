import { parseChatId } from './chat-id.js';
import { isRecord } from './json.js';
import {
	SCRIPT_PERMISSION_KEYS,
	type ChatScriptPolicySnapshot,
	type EffectiveScriptPolicy,
	type EffectiveScriptRule,
	type PendingScriptApproval,
	type ScriptApprovalPresentation,
	type ScriptPermissionKey,
	type ScriptPermissions,
	type ScriptPermissionValue,
	type ScriptRuleOverride,
	type ScriptSessionGrant,
} from './script-permissions.js';

export const SCRIPT_PERMISSION_BUILT_INS = {
	chat_id: 'allow',
	persist: 'allow',
	children: 'allow',
	start_agent: 'allow',
	resume_agent: 'allow',
	stop_agent: 'allow',
	copy_history: 'allow',
	change_target: 'ask',
	remove_agent: 'ask',
	send_message: 'allow',
	schedule: 'ask',
	read_tickets: 'allow',
	write_tickets: 'allow',
	list_chats: 'deny',
	search_transcripts: 'deny',
	read_chat: 'deny',
} as const satisfies Record<ScriptPermissionKey, ScriptPermissionValue>;

export function scriptPermissionSupportsAsk(key: ScriptPermissionKey): boolean {
	return key !== 'chat_id' && key !== 'persist' && key !== 'children';
}

function isValue(value: unknown): value is ScriptPermissionValue {
	return value === 'allow' || value === 'ask' || value === 'deny';
}

function hasOnly(value: object, keys: readonly string[]): boolean {
	return Object.keys(value).every((key) => keys.includes(key));
}

const ruleKeys = new Set<string>(SCRIPT_PERMISSION_KEYS);

function isRuleKey(key: string): key is ScriptPermissionKey {
	return ruleKeys.has(key);
}

export function parseScriptPermissions(value: unknown): ScriptPermissions | null {
	if (!isRecord(value) || !hasOnly(value, ['mode', 'rules'])) return null;
	const { mode, rules } = value;
	if (mode === 'global' || mode === 'bypass' || mode === 'off') {
		return Object.hasOwn(value, 'rules') ? null : { mode };
	}
	if (mode !== 'custom') return null;
	if (!Object.hasOwn(value, 'rules')) return { mode };
	if (!isRecord(rules)) return null;
	const normalized: Partial<Record<ScriptPermissionKey, ScriptRuleOverride>> = {};
	for (const [key, choice] of Object.entries(rules)) {
		if (!isRuleKey(key) || (choice !== 'global' && !isValue(choice))) return null;
		if (choice === 'ask' && !scriptPermissionSupportsAsk(key)) return null;
		normalized[key] = choice;
	}
	return { mode, rules: normalized };
}

function parseEffectiveRule(value: unknown, key: ScriptPermissionKey): EffectiveScriptRule | null {
	if (!isRecord(value) || !hasOnly(value, ['value', 'globalValue', 'constraint'])) return null;
	const { value: effective, globalValue, constraint } = value;
	if (!isValue(effective) || !isValue(globalValue)) return null;
	if ((effective === 'ask' || globalValue === 'ask') && !scriptPermissionSupportsAsk(key)) return null;
	if (constraint === undefined) return { value: effective, globalValue };
	if (effective !== 'deny' || (constraint !== 'workspace-disabled' &&
		constraint !== 'executor-limit' && constraint !== 'turn-profile')) return null;
	return { value: effective, globalValue, constraint };
}

function parseEffectivePolicy(value: unknown): EffectiveScriptPolicy | null {
	if (!isRecord(value) || !hasOnly(value, SCRIPT_PERMISSION_KEYS)) return null;
	const policy: Partial<EffectiveScriptPolicy> = {};
	for (const key of SCRIPT_PERMISSION_KEYS) {
		const rule = parseEffectiveRule(value[key], key);
		if (!rule) return null;
		policy[key] = rule;
	}
	return policy as EffectiveScriptPolicy;
}

function nonemptyString(value: unknown): value is string {
	return typeof value === 'string' && value.trim().length > 0;
}

function parseOperation(value: unknown): ScriptApprovalPresentation | null {
	if (!isRecord(value) || !hasOnly(value, ['summary', 'details'])) return null;
	const { summary, details } = value;
	if (!nonemptyString(summary) || !Array.isArray(details) || !details.every(nonemptyString)) return null;
	return { summary, details: [...details] };
}

function parseApproval(value: unknown): PendingScriptApproval | null {
	if (!isRecord(value) || !hasOnly(value, ['approvalId', 'allowsSession', 'expiresAt', 'operation'])) return null;
	const { approvalId, allowsSession, expiresAt } = value;
	if (!nonemptyString(approvalId) || typeof allowsSession !== 'boolean' ||
		typeof expiresAt !== 'string' || !Number.isFinite(Date.parse(expiresAt))) return null;
	const operation = parseOperation(value.operation);
	return operation ? { approvalId, allowsSession, expiresAt, operation } : null;
}

function parseGrants(value: unknown): ScriptSessionGrant[] | null {
	if (!Array.isArray(value)) return null;
	const ids = new Set<string>();
	const grants: ScriptSessionGrant[] = [];
	for (const candidate of value) {
		if (!isRecord(candidate) || !hasOnly(candidate, ['grantId', 'operation'])) return null;
		const { grantId } = candidate;
		if (!nonemptyString(grantId) || ids.has(grantId)) return null;
		const operation = parseOperation(candidate.operation);
		if (!operation) return null;
		ids.add(grantId);
		grants.push({ grantId, operation });
	}
	return grants;
}

export function parseChatScriptPolicySnapshot(value: unknown): ChatScriptPolicySnapshot | null {
	if (!isRecord(value) || !hasOnly(value, [
		'chatId', 'transcriptViewId', 'agentOwnershipEpoch', 'policyRevision', 'scriptPermissions',
		'effective', 'approval', 'sessionGrants',
	])) return null;
	let chatId: string;
	try {
		chatId = parseChatId(value.chatId);
	} catch {
		return null;
	}
	const { transcriptViewId, agentOwnershipEpoch, policyRevision } = value;
	if (!nonemptyString(transcriptViewId) || !nonemptyString(agentOwnershipEpoch) ||
		!nonemptyString(policyRevision)) return null;
	const scriptPermissions = parseScriptPermissions(value.scriptPermissions);
	const effective = parseEffectivePolicy(value.effective);
	const approval = value.approval === null ? null : parseApproval(value.approval);
	const sessionGrants = parseGrants(value.sessionGrants);
	if (!scriptPermissions || !effective || (value.approval !== null && !approval) || !sessionGrants) {
		return null;
	}
	return {
		chatId, transcriptViewId, agentOwnershipEpoch, policyRevision, scriptPermissions,
		effective, approval, sessionGrants,
	};
}
