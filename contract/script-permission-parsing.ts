import { parseChatId } from './chat-id.js';
import { isRecord } from './json.js';
import {
	CLI_PERMISSION_KEYS,
	SCRIPT_PERMISSION_KEYS,
	type ChatScriptPolicySnapshot,
	type CliDefaults,
	type CliPermissionKey,
	type CliPermissions,
	type CliPermissionValue,
	type CliRuleOverride,
	type CliTargetScope,
	type EffectiveCliPermissions,
	type EffectiveScriptPolicy,
	type EffectiveScriptRule,
	type ExecutorScriptLimits,
	type ExecutorScriptPolicySnapshot,
	type PendingScriptApproval,
	type ScriptActivity,
	type ScriptActivityPhase,
	type ScriptApprovalPresentation,
	type ScriptDefaults,
	type ScriptPermissionKey,
	type ScriptPermissionProfile,
	type ScriptPermissions,
	type ScriptPermissionValue,
	type ScriptProfileRules,
	type ScriptRuleOverride,
	type ScriptSessionGrant,
	type WorkspaceScriptPolicySnapshot,
} from './script-permissions.js';

export const SCRIPT_PERMISSION_BUILT_INS = {
	chat_id: 'allow',
	persist: 'allow',
	list_children: 'allow',
	start_chat: 'allow',
	resume_chat: 'allow',
	stop_chat: 'allow',
	reply_parent: 'allow',
	watch_turns: 'allow',
	retire_child: 'ask',
	copy_history: 'allow',
	change_target: 'ask',
	delete_chat: 'ask',
	send_message: 'allow',
	schedule: 'ask',
	read_tickets: 'allow',
	write_tickets: 'allow',
	list_chats: 'deny',
	search_transcripts: 'deny',
	read_chat: 'deny',
	read_chat_details: 'deny',
	add_row: 'deny',
	add_row_other: 'deny',
	chat_status: 'deny',
	discover_agents: 'deny',
	manage_chats: 'deny',
	read_schedules: 'deny',
	manage_schedules: 'deny',
	export_chat: 'deny',
	fork_chat: 'deny',
} as const satisfies Record<ScriptPermissionKey, ScriptPermissionValue>;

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
const maxScriptProfiles = 32;
const maxScriptProfileNameBytes = 64;
const scriptProfileIdPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const scriptProfileNameControlPattern = /[\u0000-\u001f\u007f-\u009f]/;
const scriptProfileNameEncoder = new TextEncoder();
const builtInScriptProfiles = [
	['read-only', 'Read-only'],
	['user', 'User'],
	['delegator', 'Delegator'],
	['admin', 'Admin'],
] as const;
const builtInScriptProfileIds = new Set<string>(builtInScriptProfiles.map(([id]) => id));
const builtInScriptProfileNames = new Set<string>(builtInScriptProfiles.map(([, name]) => name.toLowerCase()));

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
		if (!isRuleKey(key) || !isValue(choice) ||
			(choice === 'ask' && !scriptPermissionSupportsAsk(key))) return null;
		rules[key] = choice;
	}
	return rules;
}

export function parseScriptProfileRules(value: unknown): ScriptProfileRules | null {
	if (!isRecord(value) || !hasOnly(value, SCRIPT_PERMISSION_KEYS) ||
		!SCRIPT_PERMISSION_KEYS.every((key) => Object.hasOwn(value, key))) return null;
	const rules: Partial<Record<ScriptPermissionKey, ScriptPermissionValue>> = {};
	for (const key of SCRIPT_PERMISSION_KEYS) {
		const choice = value[key];
		if (!isValue(choice) || (choice === 'ask' && !scriptPermissionSupportsAsk(key))) return null;
		rules[key] = choice;
	}
	return rules as ScriptProfileRules;
}

function validScriptProfileName(value: unknown): value is string {
	if (typeof value !== 'string' || value.length === 0 || value !== value.trim() ||
		scriptProfileNameControlPattern.test(value)) return false;
	const bytes = scriptProfileNameEncoder.encode(value).length;
	return bytes >= 1 && bytes <= maxScriptProfileNameBytes;
}

function parseScriptProfileFields(value: unknown): ScriptPermissionProfile | null {
	if (!isRecord(value) || !hasOnly(value, ['id', 'name', 'rules'])) return null;
	const { id, name } = value;
	if (typeof id !== 'string' || !validScriptProfileName(name)) return null;
	const rules = parseScriptProfileRules(value.rules);
	return rules ? { id, name, rules } : null;
}

export function parseScriptPermissionProfile(value: unknown): ScriptPermissionProfile | null {
	const profile = parseScriptProfileFields(value);
	if (!profile) return null;
	const builtIn = builtInScriptProfiles.find(([id]) => id === profile.id);
	if (builtIn) return profile.name === builtIn[1] ? profile : null;
	if (!scriptProfileIdPattern.test(profile.id) || builtInScriptProfileIds.has(profile.id) ||
		builtInScriptProfileNames.has(profile.name.toLowerCase())) return null;
	return profile;
}

function parseBuiltInScriptProfiles(value: unknown): ScriptPermissionProfile[] | null {
	if (!Array.isArray(value) || value.length !== builtInScriptProfiles.length) return null;
	const profiles: ScriptPermissionProfile[] = [];
	for (let index = 0; index < builtInScriptProfiles.length; index += 1) {
		const [expectedId, expectedName] = builtInScriptProfiles[index]!;
		const profile = parseScriptProfileFields(value[index]);
		if (!profile || profile.id !== expectedId || profile.name !== expectedName) return null;
		profiles.push(profile);
	}
	return profiles;
}

function parseCustomScriptProfiles(value: unknown): ScriptPermissionProfile[] | null {
	if (!Array.isArray(value) || value.length > maxScriptProfiles) return null;
	const ids = new Set<string>(builtInScriptProfileIds);
	const names = new Set<string>(builtInScriptProfileNames);
	const profiles: ScriptPermissionProfile[] = [];
	for (const candidate of value) {
		const profile = parseScriptProfileFields(candidate);
		if (!profile || !scriptProfileIdPattern.test(profile.id) || ids.has(profile.id)) return null;
		const normalizedName = profile.name.toLowerCase();
		if (names.has(normalizedName)) return null;
		ids.add(profile.id);
		names.add(normalizedName);
		profiles.push(profile);
	}
	return profiles;
}

export function parseExecutorScriptLimits(value: unknown): ExecutorScriptLimits | null {
	if (!isRecord(value) || !hasOnly(value, ['allowWorkspaceReads']) ||
		typeof value.allowWorkspaceReads !== 'boolean') return null;
	return { allowWorkspaceReads: value.allowWorkspaceReads };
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
	if (mode === 'off' || mode === 'global' || mode === 'full') {
		return Object.hasOwn(value, 'rules') || Object.hasOwn(value, 'scope') ? null : { mode };
	}
	if (mode !== 'custom' || (Object.hasOwn(value, 'scope') && !isTargetScope(scope))) return null;
	const policy: CliPermissions = { mode };
	if (isTargetScope(scope)) policy.scope = scope;
	if (Object.hasOwn(value, 'rules')) {
		if (!isRecord(rules)) return null;
		const normalized: Partial<Record<CliPermissionKey, CliRuleOverride>> = {};
		for (const [key, choice] of Object.entries(rules)) {
			if (!isCliKey(key) || (choice !== 'global' && !isCliValue(choice))) return null;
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
	if (!isRecord(value) || !hasOnly(value, [
		'masterEnabled', 'scriptPolicyConfigured', 'scriptsEnabled', 'scriptDefaults', 'localScriptLimits', 'cliDefaults',
		'policyRevision', 'builtInProfiles', 'profiles', 'resolvedScriptDefaults',
	])) return null;
	const { masterEnabled, scriptPolicyConfigured, scriptsEnabled, policyRevision } = value;
	if (typeof masterEnabled !== 'boolean' || typeof scriptPolicyConfigured !== 'boolean' ||
		typeof scriptsEnabled !== 'boolean' || (scriptsEnabled && !scriptPolicyConfigured) ||
		!nonemptyString(policyRevision)) return null;
	const scriptDefaults = parseScriptDefaults(value.scriptDefaults);
	const localScriptLimits = parseExecutorScriptLimits(value.localScriptLimits);
	const cliDefaults = parseCliDefaults(value.cliDefaults);
	const builtInProfiles = parseBuiltInScriptProfiles(value.builtInProfiles);
	const profiles = parseCustomScriptProfiles(value.profiles);
	const resolvedScriptDefaults = parseScriptProfileRules(value.resolvedScriptDefaults);
	if (!scriptDefaults || !localScriptLimits || !cliDefaults || !builtInProfiles || !profiles || !resolvedScriptDefaults) {
		return null;
	}
	if (SCRIPT_PERMISSION_KEYS.some((key) =>
		Object.hasOwn(scriptDefaults, key) && resolvedScriptDefaults[key] !== scriptDefaults[key])) return null;
	return {
		masterEnabled, scriptPolicyConfigured, scriptsEnabled, policyRevision, scriptDefaults, localScriptLimits, cliDefaults,
		builtInProfiles, profiles, resolvedScriptDefaults,
	};
}

export function parseExecutorScriptPolicySnapshot(value: unknown): ExecutorScriptPolicySnapshot | null {
	if (!isRecord(value) || !hasOnly(value, [
		'executorId', 'scriptLimits', 'cliPermissions', 'effectiveCliPermissions', 'allowExecutorManagement', 'policyRevision',
	])) return null;
	const { executorId, allowExecutorManagement, policyRevision } = value;
	if (!nonemptyString(executorId) || typeof allowExecutorManagement !== 'boolean' ||
		!nonemptyString(policyRevision)) return null;
	const scriptLimits = parseExecutorScriptLimits(value.scriptLimits);
	const cliPermissions = parseCliPermissions(value.cliPermissions);
	const effectiveCliPermissions = parseEffectiveCliPermissions(value.effectiveCliPermissions);
	return scriptLimits && cliPermissions && effectiveCliPermissions
		? { executorId, allowExecutorManagement, policyRevision, scriptLimits, cliPermissions, effectiveCliPermissions }
		: null;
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
		'chatId', 'transcriptViewId', 'agentOwnershipEpoch', 'policyRevision', 'scriptPermissions',
		'effective', 'approval', 'sessionGrants', 'activities',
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
	const scriptPermissions = parseScriptPermissions(value.scriptPermissions);
	const effective = parseEffectivePolicy(value.effective);
	const approval = value.approval === null ? null : parseApproval(value.approval);
	const sessionGrants = parseGrants(value.sessionGrants);
	const activities = parseActivities(value.activities);
	if (!scriptPermissions || !effective || (value.approval !== null && !approval) || !sessionGrants || !activities) {
		return null;
	}
	if (transcriptViewId === null && (approval || sessionGrants.length > 0 || activities.length > 0)) return null;
	const waiting = activities.filter((activity) => activity.phase === 'waiting');
	if (waiting.some((activity) => approval?.toolId !== activity.toolId)) return null;
	if (waiting.length > 1) return null;
	if (approval?.toolId !== undefined && waiting.length !== 1) return null;
	return {
		chatId, transcriptViewId, agentOwnershipEpoch, policyRevision, scriptPermissions,
		effective, approval, sessionGrants, activities,
	};
}
