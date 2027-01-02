import * as m from '$lib/paraglide/messages.js';
import {
	type CliPermissionKey,
	type CliPreset,
	type ScriptPermissionKey,
	type ScriptPreset,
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

export const scriptRuleLabels: Record<ScriptPermissionKey, () => string> = {
	snippets: m.script_permissions_rule_snippets,
	preamble_data: m.script_permissions_rule_preamble_data,
	run_child_chats: m.script_permissions_rule_run_child_chats,
	archive_child_chat: m.script_permissions_rule_archive_child_chat,
	delete_child_chat: m.script_permissions_rule_delete_child_chat,
	run_chats: m.script_permissions_rule_run_chats,
	read_chats: m.script_permissions_rule_read_chats,
	send_message: m.script_permissions_rule_send_message,
	manage_chats: m.script_permissions_rule_manage_chats,
	archive_chat: m.script_permissions_rule_archive_chat,
	fork_chat: m.script_permissions_rule_fork_chat,
	answer_requests: m.script_permissions_rule_answer_requests,
	reply_parent: m.script_permissions_rule_reply_parent,
	schedules: m.script_permissions_rule_schedules,
	workflows: m.script_permissions_rule_workflows,
	read_tickets: m.permission_rule_read_tickets,
	write_tickets: m.permission_rule_write_tickets,
};

export const scriptGroups: readonly {
	id: string;
	label: () => string;
	keys: readonly ScriptPermissionKey[];
}[] = [
	{ id: 'child-chats', label: m.script_permissions_group_child_chats, keys: ['run_child_chats', 'archive_child_chat', 'delete_child_chat'] },
	{
		id: 'any-chat',
		label: m.script_permissions_group_any_chat,
		keys: [
			'run_chats', 'read_chats', 'send_message', 'manage_chats',
			'archive_chat', 'fork_chat', 'answer_requests',
		],
	},
	{ id: 'this-chat', label: m.script_permissions_group_this_chat, keys: ['reply_parent', 'schedules'] },
	{ id: 'preambles', label: m.preambles_title, keys: ['snippets', 'preamble_data'] },
	{ id: 'workflows', label: m.workflow_sidebar_title, keys: ['workflows'] },
	{ id: 'tickets', label: m.permission_group_tickets, keys: ['read_tickets', 'write_tickets'] },
];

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
