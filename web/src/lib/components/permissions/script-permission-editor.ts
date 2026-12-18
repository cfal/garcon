import * as m from '$lib/paraglide/messages.js';
import type {
	EffectiveScriptPolicy,
	EffectiveScriptRule,
	ScriptPermissionKey,
	ScriptPermissionProfile,
	ScriptPermissionValue,
	ScriptPermissions,
	ScriptProfileRules,
	ScriptRuleOverride,
} from '$shared/script-permissions';
import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
import { scriptPermissionSupportsAsk } from '$shared/script-permission-parsing';
import {
	permissionEditorGroups,
	type PermissionEditorGroup,
	type PermissionGroupLabels,
	type PermissionOption,
} from './permission-editor-types';

export type ScriptMode = ScriptPermissions['mode'];

const scriptGroups = [
	{
		id: 'self', label: m.script_permissions_group_self,
		rows: {
			chat_id: m.script_permissions_rule_chat_id,
			persist: m.script_permissions_rule_persist,
			add_row: m.script_permissions_rule_add_row,
		},
	},
	{
		id: 'delegation', label: m.script_permissions_group_delegation,
		rows: {
			list_children: m.script_permissions_rule_children,
			start_chat: m.script_permissions_rule_start,
			resume_chat: m.script_permissions_rule_resume,
			stop_chat: m.script_permissions_rule_stop,
			reply_parent: m.script_permissions_rule_reply_parent,
			watch_turns: m.script_permissions_rule_watch_turns,
			retire_child: m.script_permissions_rule_retire_child,
			copy_history: m.script_permissions_rule_copy_history,
			change_target: m.script_permissions_rule_change_target,
			delete_chat: m.script_permissions_rule_remove,
		},
	},
	{
		id: 'messaging', label: m.script_permissions_group_messaging,
		rows: { send_message: m.script_permissions_rule_send },
	},
	{
		id: 'scheduling', label: m.permission_group_schedules,
		rows: { schedule: m.script_permissions_rule_schedule },
	},
	{
		id: 'tickets', label: m.permission_group_tickets,
		rows: {
			read_tickets: m.permission_rule_read_tickets,
			write_tickets: m.permission_rule_write_tickets,
		},
	},
	{
		id: 'workspace', label: m.script_permissions_group_workspace,
		rows: {
			list_chats: m.script_permissions_rule_list_chats,
			search_transcripts: m.script_permissions_rule_search_transcripts,
			read_chat: m.script_permissions_rule_read_chat,
			read_chat_details: m.script_permissions_rule_read_chat_details,
			add_row_other: m.script_permissions_rule_add_row_other,
			chat_status: m.script_permissions_rule_chat_status,
			discover_agents: m.script_permissions_rule_discover_agents,
			manage_chats: m.script_permissions_rule_manage_chats,
			read_schedules: m.script_permissions_rule_read_schedules,
			manage_schedules: m.script_permissions_rule_manage_schedules,
			export_chat: m.script_permissions_rule_export_chat,
			fork_chat: m.script_permissions_rule_fork_chat,
		},
	},
] as const satisfies readonly PermissionGroupLabels<ScriptPermissionKey>[];

const scriptRuleLabels = new Map<ScriptPermissionKey, () => string>();
for (const group of scriptGroups) {
	for (const [key, label] of Object.entries(group.rows) as [ScriptPermissionKey, () => string][]) {
		scriptRuleLabels.set(key, label);
	}
}

export function scriptPermissionRuleLabel(id: ScriptPermissionKey): string {
	return scriptRuleLabels.get(id)?.() ?? id;
}

export function scriptPermissionModeLabel(mode: ScriptMode): string {
	switch (mode) {
		case 'global': return m.permission_mode_global();
		case 'bypass': return m.script_permissions_bypass();
		case 'custom': return m.permission_mode_custom();
		case 'off': return m.permission_mode_off();
	}
}

export function scriptPermissionModes(): PermissionOption<ScriptMode>[] {
	return [
		{ value: 'global', label: m.permission_profile_chat_mode_follow_workspace() },
		{ value: 'custom', label: m.permission_mode_custom() },
		{ value: 'off', label: m.permission_mode_off() },
		{ value: 'bypass', label: m.permission_profile_chat_mode_auto_allow_ask() },
	];
}

export function scriptPermissionValueLabel(value: ScriptPermissionValue): string {
	switch (value) {
		case 'allow': return m.permission_rule_allow();
		case 'ask': return m.permission_rule_ask();
		case 'deny': return m.permission_rule_deny();
	}
}

function choices(id: ScriptPermissionKey): PermissionOption<ScriptPermissionValue>[] {
	const values: ScriptPermissionValue[] = scriptPermissionSupportsAsk(id)
		? ['allow', 'ask', 'deny'] : ['allow', 'deny'];
	return values.map((value) => ({ value, label: scriptPermissionValueLabel(value) }));
}

function constraintLabel(constraint: EffectiveScriptRule['constraint']): string | undefined {
	switch (constraint) {
		case 'workspace-disabled': return m.script_permissions_workspace_disabled();
		case 'executor-limit': return m.script_permissions_executor_limit();
		case 'turn-profile': return m.script_permissions_turn_profile();
		case undefined: return undefined;
	}
}

function scriptRuleValue(
	mode: ScriptMode,
	rules: ScriptPermissions['rules'],
	policy: EffectiveScriptPolicy,
	id: ScriptPermissionKey,
): ScriptPermissionValue {
	const { globalValue: inherited, constraint } = policy[id];
	const choice = rules?.[id] ?? 'global';
	const saved = mode === 'custom' && choice !== 'global' ? choice : inherited;
	return constraint || mode === 'off' ? 'deny'
		: mode === 'bypass' && saved === 'ask' ? 'allow' : saved;
}

export function scriptPermissionGroups(
	mode: ScriptMode,
	rules: ScriptPermissions['rules'],
	policy: EffectiveScriptPolicy,
	preview: boolean,
): PermissionEditorGroup<ScriptPermissionKey, ScriptRuleOverride>[] {
	return permissionEditorGroups<ScriptPermissionKey, ScriptRuleOverride>(scriptGroups, (id) => {
		const { value, globalValue: inherited, constraint } = policy[id];
		const choice = rules?.[id] ?? 'global';
		const effective = scriptRuleValue(mode, rules, policy, id);
		return {
			effective: scriptPermissionValueLabel(preview ? effective : value),
			lockReason: constraintLabel(constraint),
			selection: mode === 'custom' ? {
				value: choice,
				options: [
					{ value: 'global', label: m.permission_rule_global({ value: scriptPermissionValueLabel(inherited) }) },
					...choices(id),
				],
			} : undefined,
		};
	});
}

export function scriptDefaultGroups(
	rules: ScriptProfileRules,
): PermissionEditorGroup<ScriptPermissionKey, ScriptPermissionValue>[] {
	return permissionEditorGroups<ScriptPermissionKey, ScriptPermissionValue>(scriptGroups, (id) => {
		const value = rules[id];
		return { effective: scriptPermissionValueLabel(value), selection: { value, options: choices(id) } };
	});
}

export function patchScriptRules(
	rules: ScriptPermissions['rules'],
	patch: Partial<Record<ScriptPermissionKey, ScriptRuleOverride>>,
	locked: (id: ScriptPermissionKey) => boolean = () => false,
): NonNullable<ScriptPermissions['rules']> {
	const next: NonNullable<ScriptPermissions['rules']> = { ...rules };
	for (const key of SCRIPT_PERMISSION_KEYS) {
		if (!Object.hasOwn(patch, key)) continue;
		const value = patch[key];
		if (value === undefined || locked(key)) continue;
		if (value === 'ask' && !scriptPermissionSupportsAsk(key)) continue;
		if (value === 'global') delete next[key];
		else next[key] = value;
	}
	return next;
}

export interface ScriptProfileChange {
	readonly key: ScriptPermissionKey;
	readonly from: ScriptPermissionValue;
	readonly to: ScriptPermissionValue;
	readonly widening: boolean;
}

export interface ScriptProfileStage {
	readonly rules: NonNullable<ScriptPermissions['rules']>;
	readonly changes: readonly ScriptProfileChange[];
	readonly widening: boolean;
	readonly skipped: readonly ScriptPermissionKey[];
}

function permissionRank(value: ScriptPermissionValue): number {
	return value === 'allow' ? 2 : value === 'ask' ? 1 : 0;
}

export function stageScriptProfile(
	mode: ScriptMode,
	rules: ScriptPermissions['rules'],
	policy: EffectiveScriptPolicy,
	profile: ScriptPermissionProfile,
): ScriptProfileStage {
	const next: NonNullable<ScriptPermissions['rules']> = { ...rules };
	const changes: ScriptProfileChange[] = [];
	const skipped: ScriptPermissionKey[] = [];
	let widening = false;
	for (const key of SCRIPT_PERMISSION_KEYS) {
		if (policy[key].constraint) {
			skipped.push(key);
			continue;
		}
		const from = scriptRuleValue(mode, rules, policy, key);
		const to = profile.rules[key];
		next[key] = to;
		if (to === from) continue;
		const widens = permissionRank(to) > permissionRank(from);
		if (widens) widening = true;
		changes.push({ key, from, to, widening: widens });
	}
	return { rules: next, changes, widening, skipped };
}
