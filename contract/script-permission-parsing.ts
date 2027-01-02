import { isPermissionMode } from './chat-modes.js';
import { parseChatId } from './chat-id.js';
import { isRemoteExecutorId } from './executors.js';
import { isRecord } from './json.js';
import {
	CLI_PERMISSION_KEYS,
	SCRIPT_PERMISSION_KEYS,
	SCRIPT_PRESETS,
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
	type SnippetApproval,
	type WorkflowApproval,
	type ScriptPermissionKey,
	type ScriptPermissionValue,
	type ScriptPermissions,
	type ScriptRules,
	type ScriptLimit,
	type ScriptSessionGrant,
	type WorkspaceScriptPolicySnapshot,
} from './script-permissions.js';

function isValue(value: unknown): value is ScriptPermissionValue {
	return value === 'allow' || value === 'ask' || value === 'deny';
}

function hasOnly(value: object, keys: readonly string[]): boolean {
	return Object.keys(value).every((key) => keys.includes(key));
}

const ruleKeys = new Set<string>(SCRIPT_PERMISSION_KEYS);
const cliKeys = new Set<string>(CLI_PERMISSION_KEYS);
const maxOperationBytes = 72 * 1024;
const maxOperationDetails = 32;
const maxSessionGrants = 16;
function isRuleKey(key: string): key is ScriptPermissionKey {
	return ruleKeys.has(key);
}

function isPreset(value: unknown): value is ScriptLimit {
	return typeof value === 'string' && (SCRIPT_PRESETS as readonly string[]).includes(value);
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

function parseScriptRules(value: unknown): ScriptRules | null {
	if (!isRecord(value)) return null;
	const rules: ScriptRules = {};
	for (const [key, choice] of Object.entries(value)) {
		if (!isRuleKey(key) || !isValue(choice)) return null;
		rules[key] = choice;
	}
	return rules;
}

export function parseScriptLimit(value: unknown): ScriptLimit | null {
	if (isPreset(value)) return value;
	if (!isRecord(value) || !hasOnly(value, ['rules'])) return null;
	const rules = parseScriptRules(value.rules);
	return rules ? { rules } : null;
}

function parseScriptPermissions(value: unknown): ScriptPermissions | null {
	return value === 'executor' ? value : parseScriptLimit(value);
}

function parseExecutorScriptRules(value: unknown): ExecutorScriptRules | null {
	if (!isRecord(value) || !hasOnly(value, ['scope', 'limit'])) return null;
	const { scope } = value;
	const limit = parseScriptLimit(value.limit);
	return limit && (scope === 'direct' || isTargetScope(scope)) ? { scope, limit } : null;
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

function parseCliDefaults(value: unknown): CliDefaults | null {
	if (!isRecord(value) || !hasOnly(value, ['scope', 'rules']) || !isTargetScope(value.scope)) return null;
	const rules = parseCliRules(value.rules);
	return rules ? { rules, scope: value.scope } : null;
}

function parseCliPermissions(value: unknown): CliPermissions | null {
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

function parseEffectiveCliPermissions(value: unknown): EffectiveCliPermissions | null {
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

function parseEffectiveRule(value: unknown): EffectiveScriptRule | null {
	return isRecord(value) && hasOnly(value, ['value']) && isValue(value.value) ? { value: value.value } : null;
}

function parseEffectivePolicy(value: unknown): EffectiveScriptPolicy | null {
	if (!isRecord(value) || !hasOnly(value, ['enabled', 'rules']) || typeof value.enabled !== 'boolean') {
		return null;
	}
	const source = value.rules;
	if (!isRecord(source) || !hasOnly(source, SCRIPT_PERMISSION_KEYS)) return null;
	const rules: Partial<Record<ScriptPermissionKey, EffectiveScriptRule>> = {};
	for (const key of SCRIPT_PERMISSION_KEYS) {
		const rule = parseEffectiveRule(source[key]);
		if (!rule) return null;
		rules[key] = rule;
	}
	if (!value.enabled && Object.values(rules).some((rule) => rule.value !== 'deny')) return null;
	return { enabled: value.enabled, rules: rules as EffectiveScriptPolicy['rules'] };
}

function nonemptyString(value: unknown): value is string {
	return typeof value === 'string' && value.trim().length > 0;
}

const requestViewIdPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

function isWorkflowApproval(value: unknown): value is WorkflowApproval {
	if (!isRecord(value) || !hasOnly(value, ['inputs', 'steps', 'source', 'previousSource', 'version']) ||
		(Object.hasOwn(value, 'previousSource') && typeof value.previousSource !== 'string') ||
		typeof value.inputs !== 'string' || !Array.isArray(value.steps) ||
		!(value.source === null || typeof value.source === 'string')) return false;
	if (Object.hasOwn(value, 'version')) {
		const v = value.version;
		if (!isRecord(v) || !hasOnly(v, ['revision', 'savedAt', 'savedByChatId']) ||
			typeof v.revision !== 'number' || !Number.isSafeInteger(v.revision) || v.revision < 1 ||
			typeof v.savedAt !== 'string' || !Number.isFinite(Date.parse(v.savedAt))) return false;
		if (v.savedByChatId !== null) {
			try { parseChatId(v.savedByChatId); } catch { return false; }
		}
	}
	const nullable = (item: unknown) => item === null || typeof item === 'string';
	return value.steps.every((step: unknown) => isRecord(step) &&
		hasOnly(step, ['location', 'text', 'command', 'outside', 'addsData', 'resume', 'alternatives',
			'executor', 'folder', 'agent', 'model', 'route', 'scripts', 'mode']) &&
		typeof step.location === 'string' && typeof step.text === 'string' &&
		typeof step.command === 'boolean' && typeof step.outside === 'boolean' &&
		typeof step.addsData === 'boolean' && typeof step.resume === 'boolean' &&
		Array.isArray(step.alternatives) && step.alternatives.every((v: unknown) => typeof v === 'string') &&
		[step.executor, step.folder, step.agent, step.model, step.route, step.scripts].every(nullable) &&
		(step.mode === null || isPermissionMode(step.mode)));
}

function isSnippetApproval(value: unknown, encoder: TextEncoder): value is SnippetApproval {
	const count = (v: unknown) => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
	const source = (v: unknown) => typeof v === 'string' && encoder.encode(v).length <= 64 * 1024;
	return isRecord(value) && hasOnly(value, ['kind', 'title', 'alias', 'source', 'previousSource',
		'defaultArguments', 'automatic', 'filtered', 'chats', 'schedules', 'removedGroups']) &&
		(value.kind === 'text' || value.kind === 'script') && nonemptyString(value.title) &&
		(value.alias === null || nonemptyString(value.alias)) && source(value.source) &&
		(value.previousSource === null || source(value.previousSource)) &&
		(value.defaultArguments == null || (value.previousSource === null && source(value.defaultArguments))) &&
		(value.automatic === 'off' || value.automatic === 'all-projects' || value.automatic === 'selected-projects') &&
		typeof value.filtered === 'boolean' && count(value.chats) && count(value.schedules) &&
		Array.isArray(value.removedGroups) && value.removedGroups.every(nonemptyString);
}

function parseOperation(value: unknown, allowEscapes = false): ScriptApprovalPresentation | null {
	if (!isRecord(value) || !hasOnly(value, ['summary', 'details', 'workflow', 'snippet'])) return null;
	const limit = allowEscapes ? maxOperationBytes * 6 : maxOperationBytes;
	const { summary, details } = value;
	if (!nonemptyString(summary) || summary.length > limit || !Array.isArray(details) ||
		details.length > maxOperationDetails) return null;
	const encoder = new TextEncoder();
	let bytes = 0;
	for (const line of [summary, ...details]) {
		if (typeof line !== 'string' || line.length > limit) return null;
		bytes += encoder.encode(line).length;
		if (bytes > limit) return null;
	}
	if (Object.hasOwn(value, 'snippet')) {
		if (Object.hasOwn(value, 'workflow') || !isSnippetApproval(value.snippet, encoder)) return null;
		return { summary, details: [...details], snippet: value.snippet };
	}
	if (Object.hasOwn(value, 'workflow')) {
		if (!isWorkflowApproval(value.workflow) ||
			(value.workflow.source !== null && encoder.encode(value.workflow.source).length > 64 * 1024) ||
			encoder.encode(JSON.stringify(value.workflow)).length > 256 * 1024) return null;
		return { summary, details: [...details], workflow: value.workflow };
	}
	return { summary, details: [...details] };
}

const scriptToolIdPattern = /^[!-~]{15,128}$/;

function isScriptToolId(value: unknown): value is string {
	return typeof value === 'string' && value.startsWith('garcon-script:') && scriptToolIdPattern.test(value);
}

function parseApproval(value: unknown): PendingScriptApproval | null {
	if (!isRecord(value) || !hasOnly(value, ['approvalId', 'allowsSession', 'automaticTurn', 'requestedAt', 'operation', 'toolId'])) return null;
	const { approvalId, allowsSession, automaticTurn, requestedAt } = value;
	if (!nonemptyString(approvalId) || typeof allowsSession !== 'boolean' || typeof automaticTurn !== 'boolean' ||
		typeof requestedAt !== 'string') return null;
	const time = Date.parse(requestedAt);
	if (!Number.isFinite(time) || new Date(time).toISOString() !== requestedAt) return null;
	const operation = parseOperation(value.operation, !allowsSession);
	if (!operation || ((operation.workflow || operation.snippet) && allowsSession)) return null;
	if (Object.hasOwn(value, 'toolId')) {
		if (!isScriptToolId(value.toolId)) return null;
		return { approvalId, allowsSession, automaticTurn, requestedAt, operation, toolId: value.toolId };
	}
	return { approvalId, allowsSession, automaticTurn, requestedAt, operation };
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
		if (!operation || operation.workflow || operation.snippet) return null;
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
