export const SCRIPT_PERMISSION_KEYS = [
	'run_child_chats', 'archive_child_chat', 'delete_child_chat', 'run_chats', 'read_chats', 'send_message', 'manage_chats',
	'archive_chat', 'fork_chat', 'answer_requests', 'reply_parent', 'schedules', 'workflows', 'snippets', 'read_tickets', 'write_tickets', 'preamble_data',
] as const;

export type ScriptPermissionKey = (typeof SCRIPT_PERMISSION_KEYS)[number];
export type ScriptPermissionValue = 'allow' | 'ask' | 'deny';
export type ScriptRules = Partial<Record<ScriptPermissionKey, ScriptPermissionValue>>;

export const SCRIPT_PRESETS = ['off', 'read-only', 'standard', 'privileged'] as const;
export type ScriptPreset = (typeof SCRIPT_PRESETS)[number];

export type ScriptLimit = ScriptPreset | { rules: ScriptRules };

export type ScriptPermissions = 'executor' | ScriptLimit;

export type ExecutorScope = 'this-executor' | 'direct' | 'all-executors';

export interface ExecutorScriptRules {
	scope: ExecutorScope;
	limit: ScriptLimit;
}

export interface EffectiveScriptRule {
	value: ScriptPermissionValue;
}

export interface EffectiveScriptPolicy {
	enabled: boolean;
	rules: Record<ScriptPermissionKey, EffectiveScriptRule>;
}

export const CLI_PERMISSION_KEYS = [
	'chat_metadata', 'transcripts', 'read_tickets', 'write_tickets', 'execution', 'control',
	'read_schedules', 'write_schedules', 'provider_permissions', 'maintenance', 'workspace_read',
] as const;

export type CliPermissionKey = (typeof CLI_PERMISSION_KEYS)[number];
export type CliPermissionValue = 'allow' | 'deny';
export type CliTargetScope = 'this-executor' | 'all-executors';
export type CliPermissions =
	| { mode: 'full' | 'off'; rules?: never; scope?: never }
	| { mode: 'custom'; rules?: Partial<Record<CliPermissionKey, CliPermissionValue>>; scope?: CliTargetScope };

export interface CliDefaults {
	rules: Partial<Record<CliPermissionKey, CliPermissionValue>>;
	scope: CliTargetScope;
}

export interface EffectiveCliPermissions {
	rules: Record<CliPermissionKey, CliPermissionValue>;
	scope: CliTargetScope;
	allowsManagement: boolean;
}

export type ScriptApprovalDecision = 'allow-once' | 'allow-session' | 'deny';

export interface DecideScriptApprovalRequest {
	chatId: string;
	approvalId: string;
	decision: ScriptApprovalDecision;
}

export interface RevokeScriptGrantRequest {
	chatId: string;
	grantId: string;
}

export interface WorkflowApproval {
    version?: { revision: number; savedAt: string; savedByChatId: string | null };
    previousSource?: string;
    inputs: string;
    steps: {
        addsData: boolean;
        resume: boolean;
        alternatives: string[];
        route: string | null;
        scripts: string | null;
        location: string;
        command: boolean;
        text: string;
        executor: string | null;
        folder: string | null;
        agent: string | null;
        model: string | null;
        mode: import('./chat-modes.js').PermissionMode | null;
        outside: boolean;
    }[];
    source: string | null;
}
export interface SnippetApproval {
	kind: 'text' | 'script';
	title: string;
	alias: string | null;
	source: string;
	previousSource: string | null;
	defaultArguments?: string | null;
	automatic: 'off' | 'all-projects' | 'selected-projects';
	filtered: boolean;
	chats: number;
	schedules: number;
	removedGroups: string[];
}

export interface ScriptApprovalPresentation {
	snippet?: SnippetApproval;
    workflow?: WorkflowApproval;
	summary: string;
	details: string[];
}

export type DenialCause = 'executor-limit' | 'turn-profile' | 'rule';

export type ScriptActivityPhase = 'queued' | 'running' | 'waiting';

export interface ScriptActivity {
	requestViewId: string;
	requestOrdinal: number;
	toolId: string;
	phase: ScriptActivityPhase;
}

export interface PendingScriptApproval {
	approvalId: string;
	allowsSession: boolean;
	automaticTurn: boolean;
	requestedAt: string;
	operation: ScriptApprovalPresentation;
	toolId?: string;
}

export interface ScriptSessionGrant {
	grantId: string;
	operation: ScriptApprovalPresentation;
}

export interface ChatScriptPolicySnapshot {
	chatId: string;
	transcriptViewId: string | null;
	agentOwnershipEpoch: string;
	policyRevision: string;
	chatScriptPermissions: ScriptPermissions;
	ceiling: EffectiveScriptPolicy;
	effective: EffectiveScriptPolicy;
	approval: PendingScriptApproval | null;
	sessionGrants: ScriptSessionGrant[];
	activities: ScriptActivity[];
}

export interface SetChatScriptPermissionsRequest {
	chatId: string;
	transcriptViewId: string | null;
	agentOwnershipEpoch: string;
	policyRevision: string;
	chatScriptPermissions: ScriptPermissions;
}

export interface WorkspaceScriptPolicySnapshot {
	policyRevision: string;
	localScript: ExecutorScriptRules;
	initialScript: ExecutorScriptRules;
	initialCli: CliDefaults;
}

export type SetWorkspaceScriptPermissionsRequest = WorkspaceScriptPolicySnapshot;

interface ExecutorScriptPolicy {
	policyRevision: string;
	script: ExecutorScriptRules;
	cliPermissions: CliPermissions;
	allowExecutorManagement: boolean;
}

export type SetExecutorScriptPermissionsRequest = ExecutorScriptPolicy;

export interface ExecutorScriptPolicySnapshot extends ExecutorScriptPolicy {
	executorId: string;
	effectiveCliPermissions: EffectiveCliPermissions;
}

export const CLI_PRESETS = ['off', 'read-only', 'privileged', 'admin'] as const;
export type CliPreset = (typeof CLI_PRESETS)[number];

export function scriptPreset(preset: ScriptPreset): ScriptRules {
	const rules = Object.fromEntries(SCRIPT_PERMISSION_KEYS.map(key => [key, 'deny'])) as ScriptRules;
	if (preset !== 'off') {
		for (const key of ['read_chats', 'read_tickets'] as const) rules[key] = 'allow';
	}
	if (preset === 'standard' || preset === 'privileged') {
		for (const key of ['archive_child_chat', 'send_message', 'reply_parent'] as const) rules[key] = 'allow';
	}
	if (preset === 'standard') {
		for (const key of ['run_child_chats', 'delete_child_chat', 'run_chats', 'manage_chats', 'archive_chat', 'fork_chat',
			'schedules', 'workflows', 'snippets', 'write_tickets', 'preamble_data'] as const) rules[key] = 'ask';
	}
	if (preset === 'privileged') {
		for (const key of SCRIPT_PERMISSION_KEYS) rules[key] = 'allow';
		rules.answer_requests = 'ask';
	}
	return rules;
}

export function cliPreset(preset: CliPreset): Record<CliPermissionKey, CliPermissionValue> {
	const reads = ['chat_metadata', 'transcripts', 'read_tickets', 'read_schedules'];
	const allowed = (key: CliPermissionKey) => {
		if (key === 'workspace_read' || preset === 'off') return false;
		if (preset === 'read-only') return reads.includes(key);
		return preset === 'admin' || key !== 'maintenance';
	};
	return Object.fromEntries(CLI_PERMISSION_KEYS.map(key => [key, allowed(key) ? 'allow' : 'deny'])) as Record<CliPermissionKey, CliPermissionValue>;
}
