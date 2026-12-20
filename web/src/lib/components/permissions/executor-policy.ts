import {
	CLI_PERMISSION_KEYS,
	SCRIPT_PERMISSION_KEYS,
	cliPreset,
	scriptPreset,
	type ExecutorScope,
	type WorkspaceScriptPolicySnapshot,
	type ExecutorScriptPolicySnapshot,
	type CliDefaults,
	type PermissionPreset,
	type SetExecutorScriptPermissionsRequest,
} from '$shared/script-permissions';

export const scriptPresets: PermissionPreset[] = ['off', 'read-only', 'standard', 'admin'];
export const cliPresets: PermissionPreset[] = ['off', 'read-only', 'admin'];
export const cliKeys = CLI_PERMISSION_KEYS.filter((key) => key !== 'workspace_read');

export function draftFor(
	snapshot: WorkspaceScriptPolicySnapshot | ExecutorScriptPolicySnapshot,
	initial: boolean,
) {
	const remote = 'executorId' in snapshot;
	const script = remote ? snapshot.script : initial ? snapshot.initialScript : snapshot.localScript;
	const cli = remote ? snapshot.effectiveCliPermissions : snapshot.initialCli;
	const scope: ExecutorScope =
		cli.scope === 'this-executor'
			? 'this-executor'
			: cli.rules.workspace_read === 'allow'
				? 'all-executors'
				: 'direct';
	const rules = cliPreset('off');
	for (const key of cliKeys) rules[key] = cli.rules[key] ?? 'deny';
	return {
		script: { scope: script.scope, rules: { ...script.rules } },
		scriptPreset: scriptPresets.find((p) => {
			const values = scriptPreset(p);
			return SCRIPT_PERMISSION_KEYS.every((key) => values[key] === script.rules[key]);
		}),
		cliPreset: cliPresets.find((p) => {
			const values = cliPreset(p);
			return cliKeys.every((key) => values[key] === rules[key]);
		}),
		cliScope: scope as ExecutorScope,
		cliRules: rules,
		management: remote && snapshot.allowExecutorManagement,
	};
}
export type PolicyDraft = ReturnType<typeof draftFor>;

export function cliDefaults(draft: PolicyDraft): CliDefaults {
	return {
		scope: draft.cliScope === 'this-executor' ? 'this-executor' : 'all-executors',
		rules: {
			...draft.cliRules,
			workspace_read: draft.cliScope === 'all-executors' ? 'allow' : 'deny',
		},
	};
}

export function remoteRequest(
	policyRevision: string,
	draft: PolicyDraft,
): SetExecutorScriptPermissionsRequest {
	return {
		policyRevision,
		script: draft.script,
		cliPermissions: { mode: 'custom', ...cliDefaults(draft) },
		allowExecutorManagement: draft.management,
	};
}
export function workspaceRequest(
	snapshot: WorkspaceScriptPolicySnapshot,
	initial: boolean,
	draft: PolicyDraft,
): WorkspaceScriptPolicySnapshot {
	return initial
		? { ...snapshot, initialScript: draft.script, initialCli: cliDefaults(draft) }
		: { ...snapshot, localScript: draft.script };
}

export function cliScheduleBlock(draft: PolicyDraft) {
	if (draft.cliScope !== 'all-executors') return 'scope';
	if (draft.cliRules.transcripts !== 'allow') return 'transcripts';
	if (draft.cliRules.read_schedules !== 'allow' || draft.cliRules.execution !== 'allow')
		return 'write';
	return null;
}
