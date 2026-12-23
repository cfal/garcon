import { parseChatId } from './chat-id.js';
import { isRemoteExecutorId } from './executors.js';
import { isRecord } from './json.js';
import {
	CLI_PERMISSION_KEYS,
	SCRIPT_PERMISSION_KEYS,
	type ChatScriptPolicySnapshot,
	type CliDefaults,
	type CliPermissionKey,
	type CliPermissions,
	type CliPermissionValue,
	type CliTargetScope,
	type EffectiveCliPermissions,
	type EffectiveScriptPolicy,
	type EffectiveScriptRule,
	type ExecutorScriptRules,
	type ExecutorScriptPolicySnapshot,
	type PendingScriptApproval,
	type ScriptActivity,
	type ScriptActivityPhase,
	type ScriptApprovalPresentation,
	type ScriptDefaults,
	type ScriptPermissionKey,
	scriptPreset,
	type ScriptPermissions,
	type ScriptPermissionValue,
	type ScriptRules,
	type ScriptSessionGrant,
	type WorkspaceScriptPolicySnapshot,
} from './script-permissions.js';

export const SCRIPT_PERMISSION_BUILT_INS = scriptPreset('standard');

export function scriptPermissionSupportsAsk(key: ScriptPermissionKey): boolean {
	return key !== 'chat_id' && key !== 'persist' && key !== 'list_children';
}

function isValue(value: unknown): value is ScriptPermissionValue {
	return value === 'allow' || value === 'ask' || value === 'deny';
}

function hasOnly(value: object, keys: readonly string[]): boolean {
	return Object.keys(value).every((key) => keys.includes(key));
}

const ruleKeys = new Set<string>(SCRIPT_PERMISSION_KEYS);
const cliKeys = new Set<string>(CLI_PERMISSION_KEYS);
const maxOperationBytes = 12 * 1024;
const maxOperationDetails = 32;
const maxSessionGrants = 16;
function isRuleKey(key: string): key is ScriptPermissionKey {
	return ruleKeys.has(key);
}

function isCliKey(key: string): key is CliPermissionKey {
	return cliKeys.has(key);
}

function isCliValue(value: unknown): value is CliPermissionValue {
	return value === 'allow' || value === 'deny';
}

function isTargetScope(value: unknown): value is CliTargetScope {
	return value === 'this-executor' || value === 'all-executors';
}

export function parseScriptDefaults(value: unknown): ScriptDefaults | null {
	if (!isRecord(value)) return null;
	const rules: ScriptDefaults = {};
	for (const [key, choice] of Object.entries(value)) {
		if (key === 'change_target' && isValue(choice)) continue;
		if (!isRuleKey(key) || !isValue(choice) ||
			(choice === 'ask' && !scriptPermissionSupportsAsk(key))) return null;
		rules[key] = choice;
	}
	return rules;
}

export function parseScriptRules(value: unknown): ScriptRules | null {
	if (!isRecord(value) || !hasOnly(value, SCRIPT_PERMISSION_KEYS) ||
		!SCRIPT_PERMISSION_KEYS.every((key) => Object.hasOwn(value, key))) return null;
	const rules: Partial<Record<ScriptPermissionKey, ScriptPermissionValue>> = {};
	for (const key of SCRIPT_PERMISSION_KEYS) {
		const choice = value[key];
		if (!isValue(choice) || (choice === 'ask' && !scriptPermissionSupportsAsk(key))) return null;
		rules[key] = choice;
	}
	return rules as ScriptRules;
}

export function parseExecutorScriptRules(value: unknown): ExecutorScriptRules | null {
	if (!isRecord(value) || !hasOnly(value, ['scope', 'rules'])) return null;
	const { scope } = value;
	if (!isTargetScope(scope) && scope !== 'direct') return null;
	const rules = parseScriptRules(value.rules);
	return rules ? { scope, rules } : null;
}

function parseCliRules(value: unknown): CliDefaults['rules'] | null {
	if (!isRecord(value)) return null;
	const rules: CliDefaults['rules'] = {};
	for (const [key, choice] of Object.entries(value)) {
		if (!isCliKey(key) || !isCliValue(choice)) return null;
		rules[key] = choice;
	}
	return rules;
}

export function parseCliDefaults(value: unknown): CliDefaults | null {
	if (!isRecord(value) || !hasOnly(value, ['scope', 'rules']) || !isTargetScope(value.scope)) return null;
	const rules = parseCliRules(value.rules);
	return rules ? { rules, scope: value.scope } : null;
}

export function parseCliPermissions(value: unknown): CliPermissions | null {
	if (!isRecord(value) || !hasOnly(value, ['mode', 'rules', 'scope'])) return null;
	const { mode, rules, scope } = value;
	if (mode === 'off' || mode === 'full') {
		return Object.hasOwn(value, 'rules') || Object.hasOwn(value, 'scope') ? null : { mode };
	}
	if (mode !== 'custom' || (Object.hasOwn(value, 'scope') && !isTargetScope(scope))) return null;
	const policy: CliPermissions = { mode };
	if (isTargetScope(scope)) policy.scope = scope;
	if (Object.hasOwn(value, 'rules')) {
		if (!isRecord(rules)) return null;
		const normalized: Partial<Record<CliPermissionKey, CliPermissionValue>> = {};
		for (const [key, choice] of Object.entries(rules)) {
			if (!isCliKey(key) || !isCliValue(choice)) return null;
			normalized[key] = choice;
		}
		policy.rules = normalized;
	}
	return policy;
}

export function parseEffectiveCliPermissions(value: unknown): EffectiveCliPermissions | null {
	if (!isRecord(value) || !hasOnly(value, ['scope', 'rules', 'allowsManagement']) ||
		!isTargetScope(value.scope) || typeof value.allowsManagement !== 'boolean') return null;
	const rules = parseCliRules(value.rules);
	if (!rules || !CLI_PERMISSION_KEYS.every((key) => rules[key] !== undefined)) return null;
	return { rules: rules as EffectiveCliPermissions['rules'], scope: value.scope, allowsManagement: value.allowsManagement };
}

export function parseWorkspaceScriptPolicySnapshot(value: unknown): WorkspaceScriptPolicySnapshot | null {
	if (!isRecord(value) || !hasOnly(value, ['policyRevision', 'localScript', 'initialScript', 'initialCli'])) return null;
	const { policyRevision } = value;
	const localScript = parseExecutorScriptRules(value.localScript);
	const initialScript = parseExecutorScriptRules(value.initialScript);
	const initialCli = parseCliDefaults(value.initialCli);
	return nonemptyString(policyRevision) && localScript && initialScript && initialCli
		? { policyRevision, localScript, initialScript, initialCli } : null;
}

export function parseExecutorScriptPolicySnapshot(value: unknown): ExecutorScriptPolicySnapshot | null {
	if (!isRecord(value) || !hasOnly(value, [
		'executorId', 'script', 'cliPermissions', 'effectiveCliPermissions', 'allowExecutorManagement', 'policyRevision',
	])) return null;
	const { executorId, allowExecutorManagement, policyRevision } = value;
	if (!isRemoteExecutorId(executorId) || typeof allowExecutorManagement !== 'boolean' ||
		!nonemptyString(policyRevision)) return null;
	const script = parseExecutorScriptRules(value.script);
	const cliPermissions = parseCliPermissions(value.cliPermissions);
	if (cliPermissions?.mode === 'custom' && (!cliPermissions.scope ||
		!CLI_PERMISSION_KEYS.every(key => cliPermissions.rules?.[key] !== undefined))) return null;
	const effectiveCliPermissions = parseEffectiveCliPermissions(value.effectiveCliPermissions);
	return script && cliPermissions && effectiveCliPermissions
		? { executorId, allowExecutorManagement, policyRevision, script, cliPermissions, effectiveCliPermissions }
		: null;
}

export function parseScriptPermissions(value: unknown): ScriptPermissions | null {
	if (!isRecord(value) || !hasOnly(value, ['mode', 'rules'])) return null;
	const { mode, rules } = value;
	if (mode === 'executor' || mode === 'off') {
		return Object.hasOwn(value, 'rules') ? null : { mode };
	}
	if (mode !== 'custom') return null;
	if (!Object.hasOwn(value, 'rules')) return { mode };
	if (!isRecord(rules)) return null;
	const normalized = parseScriptDefaults(rules);
	return normalized ? { mode, rules: normalized } : null;
}

function parseEffectiveRule(value: unknown, key: ScriptPermissionKey): EffectiveScriptRule | null {
	if (!isRecord(value) || !hasOnly(value, ['value', 'constraint'])) return null;
	const { value: effective, constraint } = value;
	if (!isValue(effective) || (effective === 'ask' && !scriptPermissionSupportsAsk(key))) return null;
	if (constraint === undefined) return { value: effective };
	if (effective !== 'deny' || constraint !== 'turn-profile') return null;
	return { value: effective, constraint };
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

const requestViewIdPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

function parseOperation(value: unknown): ScriptApprovalPresentation | null {
	if (!isRecord(value) || !hasOnly(value, ['summary', 'details'])) return null;
	const { summary, details } = value;
	if (!nonemptyString(summary) || summary.length > maxOperationBytes || !Array.isArray(details) ||
		details.length > maxOperationDetails) return null;
	const encoder = new TextEncoder();
	let bytes = encoder.encode(summary).length;
	for (const line of details) {
		if (typeof line !== 'string' || line.length > maxOperationBytes) return null;
		bytes += encoder.encode(line).length;
		if (bytes > maxOperationBytes) return null;
	}
	if (bytes > maxOperationBytes) return null;
	return { summary, details: [...details] };
}

const scriptToolIdPattern = /^[!-~]{15,128}$/;

function isScriptToolId(value: unknown): value is string {
	return typeof value === 'string' && value.startsWith('garcon-script:') && scriptToolIdPattern.test(value);
}

function parseApproval(value: unknown): PendingScriptApproval | null {
	if (!isRecord(value) || !hasOnly(value, ['approvalId', 'allowsSession', 'expiresAt', 'operation', 'toolId'])) return null;
	const { approvalId, allowsSession, expiresAt } = value;
	if (!nonemptyString(approvalId) || typeof allowsSession !== 'boolean' ||
		typeof expiresAt !== 'string') return null;
	const expiry = Date.parse(expiresAt);
	if (!Number.isFinite(expiry) || new Date(expiry).toISOString() !== expiresAt) return null;
	const operation = parseOperation(value.operation);
	if (!operation) return null;
	if (Object.hasOwn(value, 'toolId')) {
		if (!isScriptToolId(value.toolId)) return null;
		return { approvalId, allowsSession, expiresAt, operation, toolId: value.toolId };
	}
	return { approvalId, allowsSession, expiresAt, operation };
}

function parseActivities(value: unknown): ScriptActivity[] | null {
	if (!Array.isArray(value) || value.length > 128) return null;
	const ids = new Set<string>();
	const activities: ScriptActivity[] = [];
	for (const candidate of value) {
		if (!isRecord(candidate) || !hasOnly(candidate, ['requestViewId', 'requestOrdinal', 'toolId', 'phase'])) return null;
		const { requestViewId, requestOrdinal, toolId, phase } = candidate;
		if (typeof requestViewId !== 'string' || !requestViewIdPattern.test(requestViewId) ||
			typeof requestOrdinal !== 'number' || !Number.isSafeInteger(requestOrdinal) || requestOrdinal < 1 ||
			!isScriptToolId(toolId) || ids.has(toolId) ||
			(phase !== 'queued' && phase !== 'running' && phase !== 'waiting')) return null;
		ids.add(toolId);
		activities.push({ requestViewId, requestOrdinal, toolId, phase: phase as ScriptActivityPhase });
	}
	return activities;
}

function parseGrants(value: unknown): ScriptSessionGrant[] | null {
	if (!Array.isArray(value) || value.length > maxSessionGrants) return null;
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
		'chatId', 'transcriptViewId', 'agentOwnershipEpoch', 'policyRevision',
		'chatScriptPermissions', 'ceiling', 'effective', 'approval', 'sessionGrants', 'activities',
	])) return null;
	let chatId: string;
	try {
		chatId = parseChatId(value.chatId);
	} catch {
		return null;
	}
	const { transcriptViewId, agentOwnershipEpoch, policyRevision } = value;
	if ((transcriptViewId !== null && !nonemptyString(transcriptViewId)) || !nonemptyString(agentOwnershipEpoch) ||
		!nonemptyString(policyRevision)) return null;
	const chatScriptPermissions = parseScriptPermissions(value.chatScriptPermissions);
	const ceiling = parseEffectivePolicy(value.ceiling);
	const effective = parseEffectivePolicy(value.effective);
	const approval = value.approval === null ? null : parseApproval(value.approval);
	const sessionGrants = parseGrants(value.sessionGrants);
	const activities = parseActivities(value.activities);
	if (!chatScriptPermissions || !ceiling || !effective || (value.approval !== null && !approval) ||
		!sessionGrants || !activities) {
		return null;
	}
	if (transcriptViewId === null && (approval || sessionGrants.length > 0 || activities.length > 0)) return null;
	const waiting = activities.filter((activity) => activity.phase === 'waiting');
	if (waiting.some((activity) => approval?.toolId !== activity.toolId)) return null;
	if (waiting.length > 1) return null;
	if (approval?.toolId !== undefined && waiting.length !== 1) return null;
	return {
		chatId, transcriptViewId, agentOwnershipEpoch, policyRevision,
		chatScriptPermissions, ceiling, effective, approval, sessionGrants, activities,
	};
}
