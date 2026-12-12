import * as m from '$lib/paraglide/messages.js';
import type {
	CliDefaults,
	CliPermissionKey,
	CliPermissions,
	CliPermissionValue,
	CliRuleOverride,
	CliTargetScope,
	EffectiveCliPermissions,
} from '$shared/script-permissions';
import {
	permissionEditorGroups,
	type PermissionEditorGroup,
	type PermissionGroupLabels,
	type PermissionOption,
} from './permission-editor-types';

const cliGroups = [
	{
		id: 'chats', label: m.cli_permissions_group_chats,
		rows: {
			chat_metadata: m.cli_permissions_rule_chat_metadata,
			transcripts: m.cli_permissions_rule_transcripts,
			workspace_read: m.cli_permissions_rule_workspace_read,
		},
	},
	{
		id: 'execution', label: m.cli_permissions_group_execution,
		rows: {
			execution: m.cli_permissions_rule_execution,
			control: m.cli_permissions_rule_control,
			provider_permissions: m.cli_permissions_rule_provider_permissions,
		},
	},
	{
		id: 'schedules', label: m.permission_group_schedules,
		rows: {
			read_schedules: m.cli_permissions_rule_read_schedules,
			write_schedules: m.cli_permissions_rule_write_schedules,
		},
	},
	{
		id: 'tickets', label: m.permission_group_tickets,
		rows: {
			read_tickets: m.permission_rule_read_tickets,
			write_tickets: m.permission_rule_write_tickets,
		},
	},
	{
		id: 'maintenance', label: m.cli_permissions_group_maintenance,
		rows: { maintenance: m.cli_permissions_rule_maintenance },
	},
] as const satisfies readonly PermissionGroupLabels<CliPermissionKey>[];

function label(value: 'allow' | 'deny'): string {
	return value === 'allow' ? m.permission_rule_allow() : m.permission_rule_deny();
}

export function cliPermissionModes(): PermissionOption<CliPermissions['mode']>[] {
	return [
		{ value: 'global', label: m.permission_mode_global() },
		{ value: 'full', label: m.cli_permissions_full() },
		{ value: 'custom', label: m.permission_mode_custom() },
		{ value: 'off', label: m.permission_mode_off() },
	];
}

export function cliScopeOptions(): PermissionOption<CliTargetScope>[] {
	return [
		{ value: 'this-executor', label: m.cli_permissions_scope_this() },
		{ value: 'all-executors', label: m.cli_permissions_scope_all() },
	];
}

export function cliPermissionGroups(
	mode: CliPermissions['mode'],
	rules: CliPermissions['rules'],
	defaults: CliDefaults,
	savedEffective?: EffectiveCliPermissions,
): PermissionEditorGroup<CliPermissionKey, CliRuleOverride>[] {
	return permissionEditorGroups<CliPermissionKey, CliRuleOverride>(cliGroups, (id) => {
		const inherited = defaults.rules[id] ?? 'deny';
		const choice = rules?.[id] ?? 'global';
		const effective =
			mode === 'off' ? 'deny'
				: mode === 'full' ? 'allow'
					: mode === 'global' || choice === 'global' ? inherited : choice;
		return {
			effective: label(savedEffective?.rules[id] ?? effective),
			selection: mode === 'custom' ? {
				value: choice,
				options: [
					{ value: 'global', label: m.permission_rule_global({ value: label(inherited) }) },
					{ value: 'allow', label: label('allow') },
					{ value: 'deny', label: label('deny') },
				],
			} : undefined,
		};
	});
}

export function cliDefaultGroups(
	rules: CliDefaults['rules'],
): PermissionEditorGroup<CliPermissionKey, CliPermissionValue>[] {
	return permissionEditorGroups<CliPermissionKey, CliPermissionValue>(cliGroups, (id) => {
		const value = rules[id] ?? 'deny';
		return {
			effective: label(value),
			selection: {
				value,
				options: [
					{ value: 'allow', label: label('allow') },
					{ value: 'deny', label: label('deny') },
				],
			},
		};
	});
}

export function cliReadOnlyRules(): NonNullable<CliPermissions['rules']> {
	return {
		chat_metadata: 'allow',
		transcripts: 'allow',
		read_tickets: 'allow',
		read_schedules: 'allow',
		workspace_read: 'deny',
		write_tickets: 'deny',
		execution: 'deny',
		control: 'deny',
		write_schedules: 'deny',
		provider_permissions: 'deny',
		maintenance: 'deny',
	};
}
