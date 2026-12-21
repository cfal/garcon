export const SCRIPT_PERMISSION_KEYS = [
	'chat_id', 'persist', 'list_children', 'start_chat', 'resume_chat', 'stop_chat',
	'reply_parent', 'watch_turns', 'retire_child',
	'copy_history', 'change_target', 'delete_chat', 'send_message', 'schedule',
	'read_tickets', 'write_tickets', 'list_chats', 'search_transcripts', 'read_chat', 'read_chat_details',
	'add_row', 'add_row_other', 'chat_status', 'discover_agents', 'manage_chats',
	'read_schedules', 'manage_schedules', 'export_chat', 'fork_chat',
] as const;

export type ScriptPermissionKey = (typeof SCRIPT_PERMISSION_KEYS)[number];
export type ScriptPermissionValue = 'allow' | 'ask' | 'deny';
export type ScriptRuleOverride = 'global' | ScriptPermissionValue;
export type ScriptDefaults = Partial<Record<ScriptPermissionKey, ScriptPermissionValue>>;
export type ScriptProfileRules = Record<ScriptPermissionKey, ScriptPermissionValue>;

export interface ScriptPermissionProfile {
	id: string;
	name: string;
	rules: ScriptProfileRules;
}

export type ScriptPermissionProfileChange =
	| { kind: 'create'; profile: ScriptPermissionProfile }
	| { kind: 'update'; profile: ScriptPermissionProfile }
	| { kind: 'delete'; id: string };

export interface SetScriptPermissionProfileRequest {
	policyRevision: string;
	change: ScriptPermissionProfileChange;
}

export type ScriptPermissions =
	| { mode: 'global' | 'bypass' | 'off'; rules?: never }
	| { mode: 'custom'; rules?: Partial<Record<ScriptPermissionKey, ScriptRuleOverride>> };

export interface ExecutorScriptLimits {
	allowWorkspaceReads: boolean;
}

export interface EffectiveScriptRule {
	value: ScriptPermissionValue;
	globalValue: ScriptPermissionValue;
	constraint?: 'workspace-disabled' | 'executor-limit' | 'turn-profile';
}

export type EffectiveScriptPolicy = Record<ScriptPermissionKey, EffectiveScriptRule>;

export const CLI_PERMISSION_KEYS = [
	'chat_metadata', 'transcripts', 'read_tickets', 'write_tickets', 'execution', 'control',
	'read_schedules', 'write_schedules', 'provider_permissions', 'maintenance', 'workspace_read',
] as const;

export type CliPermissionKey = (typeof CLI_PERMISSION_KEYS)[number];
export type CliPermissionValue = 'allow' | 'deny';
export type CliRuleOverride = 'global' | CliPermissionValue;
export type CliTargetScope = 'this-executor' | 'all-executors';
export type CliPermissions =
	| { mode: 'global' | 'full' | 'off'; rules?: never; scope?: never }
	| { mode: 'custom'; rules?: Partial<Record<CliPermissionKey, CliRuleOverride>>; scope?: CliTargetScope };

export interface CliDefaults {
	rules: Partial<Record<CliPermissionKey, CliPermissionValue>>;
	scope: CliTargetScope;
}

export interface EffectiveCliPermissions {
	rules: Record<CliPermissionKey, CliPermissionValue>;
	scope: CliTargetScope;
	allowsManagement: boolean;
}

export interface SetChatScriptPermissionsRequest {
	chatId: string;
	transcriptViewId: string | null;
	agentOwnershipEpoch: string;
	policyRevision: string;
	scriptPermissions: ScriptPermissions;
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

export interface ScriptApprovalPresentation {
	summary: string;
	details: string[];
}

export type DenialCause = 'workspace-disabled' | 'executor-limit' | 'turn-profile' | 'rule';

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
	expiresAt: string;
	operation: ScriptApprovalPresentation;
	toolId?: string;
}

export interface ScriptSessionGrant {
	grantId: string;
	operation: ScriptApprovalPresentation;
}

export interface ChatScriptPolicySnapshot extends SetChatScriptPermissionsRequest {
	effective: EffectiveScriptPolicy;
	approval: PendingScriptApproval | null;
	sessionGrants: ScriptSessionGrant[];
	activities: ScriptActivity[];
}

interface WorkspaceScriptPolicyFields {
	policyRevision: string;
	scriptsEnabled: boolean;
	scriptDefaults: ScriptDefaults;
	localScriptLimits: ExecutorScriptLimits;
	cliDefaults: CliDefaults;
}

export interface SetWorkspaceScriptPermissionsRequest extends WorkspaceScriptPolicyFields {
	configureScriptPolicy?: boolean;
}

export interface WorkspaceScriptPolicySnapshot extends WorkspaceScriptPolicyFields {
	masterEnabled: boolean;
	scriptPolicyConfigured: boolean;
	builtInProfiles: ScriptPermissionProfile[];
	profiles: ScriptPermissionProfile[];
	resolvedScriptDefaults: Record<ScriptPermissionKey, ScriptPermissionValue>;
}

interface ExecutorScriptPolicy {
	policyRevision: string;
	scriptLimits: ExecutorScriptLimits;
	cliPermissions: CliPermissions;
	allowExecutorManagement: boolean;
}

export interface SetExecutorScriptPermissionsRequest extends ExecutorScriptPolicy {
	reviewedCliDefaults?: CliDefaults;
}

export interface ExecutorScriptPolicySnapshot extends ExecutorScriptPolicy {
	executorId: string;
	effectiveCliPermissions: EffectiveCliPermissions;
}
