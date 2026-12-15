import * as m from '$lib/paraglide/messages.js';
import type {
	EffectiveScriptPolicy,
	EffectiveScriptRule,
	ScriptDefaults,
	ScriptPermissionKey,
	ScriptPermissionValue,
	ScriptPermissions,
	ScriptRuleOverride,
} from '$shared/script-permissions';
import {
	SCRIPT_PERMISSION_BUILT_INS,
	scriptPermissionSupportsAsk,
} from '$shared/script-permission-parsing';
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

export function scriptPermissionModeLabel(mode: ScriptMode): string {
	switch (mode) {
		case 'global': return m.permission_mode_global();
		case 'bypass': return m.script_permissions_bypass();
		case 'custom': return m.permission_mode_custom();
		case 'off': return m.permission_mode_off();
	}
}

export function scriptPermissionModes(): PermissionOption<ScriptMode>[] {
	return (['global', 'bypass', 'custom', 'off'] as const).map((value) => ({
		value,
		label: scriptPermissionModeLabel(value),
	}));
}

function label(value: ScriptPermissionValue): string {
	switch (value) {
		case 'allow': return m.permission_rule_allow();
		case 'ask': return m.permission_rule_ask();
		case 'deny': return m.permission_rule_deny();
	}
}

function choices(id: ScriptPermissionKey): PermissionOption<ScriptPermissionValue>[] {
	const values: ScriptPermissionValue[] = scriptPermissionSupportsAsk(id)
		? ['allow', 'ask', 'deny'] : ['allow', 'deny'];
	return values.map((value) => ({ value, label: label(value) }));
}

function constraintLabel(constraint: EffectiveScriptRule['constraint']): string | undefined {
	switch (constraint) {
		case 'workspace-disabled': return m.script_permissions_workspace_disabled();
		case 'executor-limit': return m.script_permissions_executor_limit();
		case 'turn-profile': return m.script_permissions_turn_profile();
		case undefined: return undefined;
	}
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
		const saved = mode === 'custom' && choice !== 'global' ? choice : inherited;
		const effective =
			constraint || mode === 'off' ? 'deny'
				: mode === 'bypass' && saved === 'ask' ? 'allow' : saved;
		return {
			effective: label(preview ? effective : value),
			lockReason: constraintLabel(constraint),
			selection: mode === 'custom' ? {
				value: choice,
				options: [
					{ value: 'global', label: m.permission_rule_global({ value: label(inherited) }) },
					...choices(id),
				],
			} : undefined,
		};
	});
}

export function scriptDefaultGroups(
	rules: ScriptDefaults,
): PermissionEditorGroup<ScriptPermissionKey, ScriptPermissionValue>[] {
	return permissionEditorGroups<ScriptPermissionKey, ScriptPermissionValue>(scriptGroups, (id) => {
		const value = rules[id] ?? SCRIPT_PERMISSION_BUILT_INS[id];
		return { effective: label(value), selection: { value, options: choices(id) } };
	});
}
