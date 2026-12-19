import * as m from '$lib/paraglide/messages.js';
import {
	CLI_PERMISSION_KEYS,
	type CliDefaults,
	type CliPermissionKey,
	type CliPermissions,
	type CliPermissionValue,
	type CliRuleOverride,
	type CliTargetScope,
	type EffectiveCliPermissions,
} from '$shared/script-permissions';
import {
	permissionEditorGroups,
	type PermissionEditorGroup,
	type PermissionGroupLabels,
	type PermissionOption,
} from './permission-editor-types';

const cliRuleLabels: Record<CliPermissionKey, () => string> = {
	chat_metadata: m.cli_permissions_rule_chat_metadata,
	transcripts: m.cli_permissions_rule_transcripts,
	workspace_read: m.cli_permissions_rule_workspace_read,
	execution: m.cli_permissions_rule_execution,
	control: m.cli_permissions_rule_control,
	provider_permissions: m.cli_permissions_rule_provider_permissions,
	read_schedules: m.cli_permissions_rule_read_schedules,
	write_schedules: m.cli_permissions_rule_write_schedules,
	read_tickets: m.permission_rule_read_tickets,
	write_tickets: m.permission_rule_write_tickets,
	maintenance: m.cli_permissions_rule_maintenance,
};

const cliGroups = [
	{
		id: 'chats',
		label: m.cli_permissions_group_chats,
		rows: {
			chat_metadata: cliRuleLabels.chat_metadata,
			transcripts: cliRuleLabels.transcripts,
			workspace_read: cliRuleLabels.workspace_read,
		},
	},
	{
		id: 'execution',
		label: m.cli_permissions_group_execution,
		rows: {
			execution: cliRuleLabels.execution,
			control: cliRuleLabels.control,
			provider_permissions: cliRuleLabels.provider_permissions,
		},
	},
	{
		id: 'schedules',
		label: m.permission_group_schedules,
		rows: {
			read_schedules: cliRuleLabels.read_schedules,
			write_schedules: cliRuleLabels.write_schedules,
		},
	},
	{
		id: 'tickets',
		label: m.permission_group_tickets,
		rows: {
			read_tickets: cliRuleLabels.read_tickets,
			write_tickets: cliRuleLabels.write_tickets,
		},
	},
	{
		id: 'maintenance',
		label: m.cli_permissions_group_maintenance,
		rows: { maintenance: cliRuleLabels.maintenance },
	},
] as const satisfies readonly PermissionGroupLabels<CliPermissionKey>[];

function label(value: 'allow' | 'deny'): string {
	return value === 'allow' ? m.permission_rule_allow() : m.permission_rule_deny();
}

export function cliPermissionRuleLabel(key: CliPermissionKey): string {
	return cliRuleLabels[key]();
}

export function cliPermissionModeLabel(mode: CliPermissions['mode']): string {
	switch (mode) {
		case 'global':
			return m.permission_mode_global();
		case 'full':
			return m.cli_permissions_full();
		case 'custom':
			return m.permission_mode_custom();
		case 'off':
			return m.permission_mode_off();
	}
}

export function cliPermissionModes(): PermissionOption<CliPermissions['mode']>[] {
	return (['global', 'full', 'custom', 'off'] as const).map((value) => ({
		value,
		label: cliPermissionModeLabel(value),
	}));
}

export function cliScopeOptions(): PermissionOption<CliTargetScope>[] {
	return [
		{ value: 'this-executor', label: m.cli_permissions_scope_this() },
		{ value: 'all-executors', label: m.cli_permissions_scope_all() },
	];
}

export function cliScopeLabel(scope: CliTargetScope): string {
	return scope === 'all-executors' ? m.cli_permissions_scope_all() : m.cli_permissions_scope_this();
}

export function cliEffectiveScope(
	mode: CliPermissions['mode'],
	scope: CliTargetScope | undefined,
	defaults: CliDefaults,
): CliTargetScope {
	switch (mode) {
		case 'global':
			return defaults.scope;
		case 'full':
			return 'all-executors';
		case 'custom':
			return scope ?? 'this-executor';
		case 'off':
			return 'this-executor';
	}
}

export function cliEffectiveRules(
	mode: CliPermissions['mode'],
	rules: Partial<Record<CliPermissionKey, CliRuleOverride>> | undefined,
	defaults: CliDefaults,
): Record<CliPermissionKey, CliPermissionValue> {
	const resolved = {} as Record<CliPermissionKey, CliPermissionValue>;
	for (const key of CLI_PERMISSION_KEYS) {
		const inherited = defaults.rules[key] ?? 'deny';
		const choice = rules?.[key] ?? 'global';
		resolved[key] =
			mode === 'off'
				? 'deny'
				: mode === 'full'
					? 'allow'
					: mode === 'global' || choice === 'global'
						? inherited
						: choice;
	}
	return resolved;
}

export function sparseCliRules(
	rules: Partial<Record<CliPermissionKey, CliRuleOverride>> | undefined,
): Partial<Record<CliPermissionKey, CliPermissionValue>> {
	const sparse: Partial<Record<CliPermissionKey, CliPermissionValue>> = {};
	if (!rules) return sparse;
	for (const key of CLI_PERMISSION_KEYS) {
		const value = rules[key];
		if (value === 'allow' || value === 'deny') sparse[key] = value;
	}
	return sparse;
}

export function customCliPermissions(
	rules: Partial<Record<CliPermissionKey, CliPermissionValue>>,
	scope: CliTargetScope,
): Extract<CliPermissions, { mode: 'custom' }> {
	const sparse: Partial<Record<CliPermissionKey, CliRuleOverride>> = {};
	for (const key of CLI_PERMISSION_KEYS) {
		const value = rules[key];
		if (value === 'allow' || value === 'deny') sparse[key] = value;
	}
	return Object.keys(sparse).length > 0
		? { mode: 'custom', scope, rules: sparse }
		: { mode: 'custom', scope };
}

export function sameCliPermissions(left: CliPermissions, right: CliPermissions): boolean {
	if (left.mode !== right.mode) return false;
	if (left.mode !== 'custom') return true;
	if ((left.scope ?? 'this-executor') !== (right.scope ?? 'this-executor')) return false;
	return CLI_PERMISSION_KEYS.every(
		(key) => (left.rules?.[key] ?? 'global') === (right.rules?.[key] ?? 'global'),
	);
}

export interface CliAccessState {
	readonly cliPermissions: CliPermissions;
	readonly allowExecutorManagement: boolean;
	readonly allowWorkspaceReads: boolean;
}

export interface CliAccessWidening {
	readonly rules: readonly CliPermissionKey[];
	readonly scope: boolean;
	readonly management: boolean;
	readonly managementRetained: boolean;
	readonly workspaceReads: boolean;
}

export function cliAccessWidening(
	base: CliAccessState,
	draft: CliAccessState,
	defaults: CliDefaults,
): CliAccessWidening {
	const baseRules = cliEffectiveRules(
		base.cliPermissions.mode,
		base.cliPermissions.mode === 'custom' ? base.cliPermissions.rules : undefined,
		defaults,
	);
	const draftRules = cliEffectiveRules(
		draft.cliPermissions.mode,
		draft.cliPermissions.mode === 'custom' ? draft.cliPermissions.rules : undefined,
		defaults,
	);
	const baseManagement = base.cliPermissions.mode !== 'off' && base.allowExecutorManagement;
	const draftManagement = draft.cliPermissions.mode !== 'off' && draft.allowExecutorManagement;
	const baseScope = cliEffectiveScope(
		base.cliPermissions.mode,
		base.cliPermissions.mode === 'custom' ? base.cliPermissions.scope : undefined,
		defaults,
	);
	const draftScope = cliEffectiveScope(
		draft.cliPermissions.mode,
		draft.cliPermissions.mode === 'custom' ? draft.cliPermissions.scope : undefined,
		defaults,
	);
	const draftHasAccess =
		draftManagement || CLI_PERMISSION_KEYS.some((key) => draftRules[key] === 'allow');
	const management = !baseManagement && draftManagement;
	return {
		rules: CLI_PERMISSION_KEYS.filter(
			(key) => baseRules[key] === 'deny' && draftRules[key] === 'allow',
		),
		scope: baseScope === 'this-executor' && draftScope === 'all-executors' && draftHasAccess,
		management,
		managementRetained:
			management &&
			base.cliPermissions.mode === 'off' &&
			base.allowExecutorManagement &&
			draft.cliPermissions.mode !== 'off',
		workspaceReads: !base.allowWorkspaceReads && draft.allowWorkspaceReads,
	};
}

export function hasCliAccessWidening(widening: CliAccessWidening): boolean {
	return (
		widening.rules.length > 0 ||
		widening.scope ||
		widening.management ||
		widening.workspaceReads
	);
}

export function cliPermissionGroups(
	mode: CliPermissions['mode'],
	rules: CliPermissions['rules'],
	defaults: CliDefaults,
	savedEffective?: EffectiveCliPermissions,
): PermissionEditorGroup<CliPermissionKey, CliRuleOverride>[] {
	const effectiveRules = cliEffectiveRules(mode, rules, defaults);
	return permissionEditorGroups<CliPermissionKey, CliRuleOverride>(cliGroups, (id) => {
		const choice = rules?.[id] ?? 'global';
		const effective = savedEffective?.rules[id] ?? effectiveRules[id];
		const inherited = choice === 'global' ? effective : (defaults.rules[id] ?? 'deny');
		return {
			effective: label(effective),
			selection:
				mode === 'custom'
					? {
							value: choice,
							options: [
								{ value: 'global', label: m.permission_rule_global({ value: label(inherited) }) },
								...(['allow', 'deny'] as const).map((value) => ({
									value,
									label: label(value),
								})),
							],
						}
					: undefined,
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
