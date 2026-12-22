import * as m from '$lib/paraglide/messages.js';
import type {
	CliPermissionKey,
	CliPreset,
	ScriptPermissionKey,
	ScriptPreset,
} from '$shared/script-permissions';
export const cliRuleLabels: Record<Exclude<CliPermissionKey, 'workspace_read'>, () => string> = {
	chat_metadata: m.cli_permissions_rule_chat_metadata,
	transcripts: m.executor_policy_read_transcripts,
	execution: m.executor_policy_execution,
	control: m.cli_permissions_rule_control,
	provider_permissions: m.cli_permissions_rule_provider_permissions,
	read_schedules: m.cli_permissions_rule_read_schedules,
	write_schedules: m.executor_policy_write,
	read_tickets: m.permission_rule_read_tickets,
	write_tickets: m.permission_rule_write_tickets,
	maintenance: m.cli_permissions_rule_maintenance,
};

export const presetLabels = {
	off: m.executor_policy_off,
	'read-only': m.executor_policy_read,
	standard: m.executor_policy_standard,
	privileged: m.executor_policy_privileged,
	admin: m.executor_policy_admin,
	custom: m.executor_policy_custom,
} satisfies Record<ScriptPreset | CliPreset | 'custom', () => string>;

export const scriptGroups = [
	{
		id: 'self',
		label: m.script_permissions_group_self,
		rows: {
			chat_id: m.script_permissions_rule_chat_id,
			persist: m.script_permissions_rule_persist,
			add_row: m.script_permissions_rule_add_row,
		},
	},
	{
		id: 'delegation',
		label: m.script_permissions_group_delegation,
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
		id: 'messaging',
		label: m.script_permissions_group_messaging,
		rows: { send_message: m.script_permissions_rule_send },
	},
	{
		id: 'scheduling',
		label: m.executor_policy_chat_schedules,
		rows: {
			schedule: m.executor_policy_script_schedule,
			read_schedules: m.script_permissions_rule_read_schedules,
			manage_schedules: m.executor_policy_script_manage,
		},
	},
	{
		id: 'tickets',
		label: m.permission_group_tickets,
		rows: {
			read_tickets: m.permission_rule_read_tickets,
			write_tickets: m.permission_rule_write_tickets,
		},
	},
	{
		id: 'workspace',
		label: m.script_permissions_group_workspace,
		rows: {
			list_chats: m.script_permissions_rule_list_chats,
			search_transcripts: m.script_permissions_rule_search_transcripts,
			read_chat: m.script_permissions_rule_read_chat,
			read_chat_details: m.script_permissions_rule_read_chat_details,
			add_row_other: m.script_permissions_rule_add_row_other,
			chat_status: m.script_permissions_rule_chat_status,
			discover_agents: m.script_permissions_rule_discover_agents,
			manage_chats: m.script_permissions_rule_manage_chats,

			export_chat: m.script_permissions_rule_export_chat,
			fork_chat: m.script_permissions_rule_fork_chat,
		},
	},
] as const satisfies readonly {
	id: string;
	label: () => string;
	rows: Partial<Record<ScriptPermissionKey, () => string>>;
}[];

export const cliGroups = [
	{
		id: 'chats',
		label: m.cli_permissions_group_chats,
		keys: ['chat_metadata', 'transcripts', 'execution', 'control', 'provider_permissions'],
	},
	{
		id: 'schedules',
		label: m.executor_policy_schedules,
		keys: ['read_schedules', 'write_schedules'],
	},
	{ id: 'tickets', label: m.permission_group_tickets, keys: ['read_tickets', 'write_tickets'] },
	{ id: 'maintenance', label: m.cli_permissions_group_maintenance, keys: ['maintenance'] },
] as const satisfies readonly {
	id: string;
	label: () => string;
	keys: readonly CliPermissionKey[];
}[];
