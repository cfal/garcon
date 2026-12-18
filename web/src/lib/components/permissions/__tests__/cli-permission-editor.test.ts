import { describe, expect, it } from 'vitest';
import { CLI_PERMISSION_KEYS, type CliDefaults, type CliPermissions } from '$shared/script-permissions';
import {
	cliAccessWidening,
	cliEffectiveRules,
	cliEffectiveScope,
	cliPermissionGroups,
	cliPermissionModeLabel,
	cliPermissionRuleLabel,
	cliReadOnlyRules,
	cliScopeLabel,
	customCliPermissions,
	hasCliAccessWidening,
	sameCliPermissions,
	sparseCliRules,
} from '../cli-permission-editor';

const defaults: CliDefaults = {
	scope: 'all-executors',
	rules: {
		chat_metadata: 'allow',
		transcripts: 'allow',
		write_tickets: 'allow',
	},
};

describe('cli permission editor helpers', () => {
	it('resolves effective rules and scope from the current workspace defaults', () => {
		expect(cliEffectiveRules('global', undefined, defaults)).toMatchObject({
			chat_metadata: 'allow',
			transcripts: 'allow',
			write_tickets: 'allow',
			workspace_read: 'deny',
			maintenance: 'deny',
		});
		expect(cliEffectiveRules('full', undefined, defaults)).toEqual(
			Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, 'allow'])),
		);
		expect(cliEffectiveRules('off', { transcripts: 'allow' }, defaults)).toEqual(
			Object.fromEntries(CLI_PERMISSION_KEYS.map((key) => [key, 'deny'])),
		);
		expect(
			cliEffectiveRules(
				'custom',
				{ transcripts: 'deny', workspace_read: 'allow', chat_metadata: 'global' },
				defaults,
			),
		).toMatchObject({
			chat_metadata: 'allow',
			transcripts: 'deny',
			workspace_read: 'allow',
			write_tickets: 'allow',
			control: 'deny',
		});
		expect(cliEffectiveScope('global', undefined, defaults)).toBe('all-executors');
		expect(cliEffectiveScope('full', undefined, defaults)).toBe('all-executors');
		expect(cliEffectiveScope('custom', undefined, defaults)).toBe('this-executor');
		expect(cliEffectiveScope('custom', 'all-executors', defaults)).toBe('all-executors');
		expect(cliEffectiveScope('off', 'all-executors', defaults)).toBe('this-executor');
		expect(cliEffectiveScope('global', undefined, { ...defaults, scope: 'this-executor' })).toBe(
			'this-executor',
		);
	});

	it('normalizes sparse custom rules and omits scope and rules outside Custom', () => {
		expect(sparseCliRules({ chat_metadata: 'global', transcripts: 'allow', control: 'deny' })).toEqual({
			transcripts: 'allow',
			control: 'deny',
		});
		expect(sparseCliRules(undefined)).toEqual({});
		expect(customCliPermissions({}, 'this-executor')).toEqual({
			mode: 'custom',
			scope: 'this-executor',
		});
		expect(customCliPermissions({ transcripts: 'allow' }, 'all-executors')).toEqual({
			mode: 'custom',
			scope: 'all-executors',
			rules: { transcripts: 'allow' },
		});
		expect(sameCliPermissions({ mode: 'custom' }, { mode: 'custom', scope: 'this-executor' })).toBe(
			true,
		);
		expect(
			sameCliPermissions(
				{ mode: 'custom', rules: { transcripts: 'allow' } },
				{ mode: 'custom', scope: 'this-executor', rules: { transcripts: 'allow', control: 'global' } },
			),
		).toBe(true);
		expect(
			sameCliPermissions(
				{ mode: 'custom', scope: 'this-executor' },
				{ mode: 'custom', scope: 'all-executors' },
			),
		).toBe(false);
		expect(
			sameCliPermissions(
				{ mode: 'full', rules: { transcripts: 'deny' } } as unknown as CliPermissions,
				{ mode: 'full' },
			),
		).toBe(true);
	});

	it('detects added allows, broader scope, management and workspace reads', () => {
		const off = {
			cliPermissions: { mode: 'off' } as CliPermissions,
			allowExecutorManagement: false,
			allowWorkspaceReads: false,
		};
		const full = {
			cliPermissions: { mode: 'full' } as CliPermissions,
			allowExecutorManagement: false,
			allowWorkspaceReads: false,
		};
		expect(cliAccessWidening(off, full, defaults)).toEqual({
			rules: [...CLI_PERMISSION_KEYS],
			scope: true,
			management: false,
			managementRetained: false,
			workspaceReads: false,
		});
		expect(hasCliAccessWidening(cliAccessWidening(off, full, defaults))).toBe(true);
		expect(
			cliAccessWidening(
				{ ...off, allowExecutorManagement: true },
				{ ...full, allowExecutorManagement: true },
				defaults,
			),
		).toMatchObject({ management: true, managementRetained: true });
		expect(
			cliAccessWidening(
				{ ...full, allowExecutorManagement: false },
				{ ...full, allowExecutorManagement: true },
				defaults,
			),
		).toMatchObject({ rules: [], scope: false, management: true, managementRetained: false });
		expect(
			cliAccessWidening(
				full,
				{ ...full, cliPermissions: { mode: 'global' } },
				defaults,
			),
		).toMatchObject({ rules: [], scope: false, management: false });
		expect(
			cliAccessWidening(
				{ ...full, cliPermissions: { mode: 'global' } },
				full,
				defaults,
			).rules,
		).toEqual(CLI_PERMISSION_KEYS.filter((key) => defaults.rules[key] !== 'allow'));
		const customNarrow: CliPermissions = {
			mode: 'custom',
			scope: 'this-executor',
			rules: { transcripts: 'allow' },
		};
		const customWide: CliPermissions = {
			mode: 'custom',
			scope: 'all-executors',
			rules: { transcripts: 'allow', control: 'allow' },
		};
		expect(
			cliAccessWidening(
				{ ...full, cliPermissions: customNarrow },
				{ ...full, cliPermissions: customWide },
				defaults,
			),
		).toMatchObject({ rules: ['control'], scope: true, management: false });
		expect(
			cliAccessWidening(
				{ ...full, cliPermissions: { mode: 'custom', scope: 'all-executors' } },
				{ ...full, cliPermissions: { mode: 'custom', scope: 'this-executor' } },
				defaults,
			),
		).toMatchObject({ rules: [], scope: false });
		expect(
			cliAccessWidening(
				{ ...off, cliPermissions: { mode: 'custom' } },
				{ ...off, cliPermissions: { mode: 'custom', scope: 'all-executors' } },
				defaults,
			),
		).toMatchObject({ rules: [], scope: true });
		expect(
			cliAccessWidening(
				{ ...off, cliPermissions: { mode: 'custom' } },
				{ ...off, cliPermissions: { mode: 'custom', scope: 'all-executors' } },
				{ scope: 'this-executor', rules: {} },
			),
		).toMatchObject({ rules: [], scope: false });
		expect(
			cliAccessWidening(
				{ ...full, allowWorkspaceReads: false },
				{ ...full, allowWorkspaceReads: true },
				defaults,
			),
		).toMatchObject({ workspaceReads: true });
		expect(hasCliAccessWidening(cliAccessWidening(full, full, defaults))).toBe(false);
	});

	it('keeps the read-only preset narrow without Ask', () => {
		const rules = cliReadOnlyRules();
		expect(rules).toMatchObject({
			chat_metadata: 'allow',
			transcripts: 'allow',
			read_tickets: 'allow',
			read_schedules: 'allow',
			workspace_read: 'deny',
			write_tickets: 'deny',
			execution: 'deny',
			control: 'deny',
			provider_permissions: 'deny',
			write_schedules: 'deny',
			maintenance: 'deny',
		});
		expect(Object.values(rules)).not.toContain('ask');
		expect(Object.values(rules).every((value) => value === 'allow' || value === 'deny')).toBe(true);
		expect(
			cliPermissionGroups('custom', rules, defaults).every((group) =>
				group.rows.every(
					(row) =>
						row.selection !== undefined &&
						row.selection.options.every(
							(option) =>
								option.value === 'global' ||
								option.value === 'allow' ||
								option.value === 'deny',
						),
				),
			),
		).toBe(true);
	});

	it('labels CLI rules, modes and scopes with shared translations', () => {
		expect(cliPermissionRuleLabel('chat_metadata')).toBe('Chat metadata');
		expect(cliPermissionRuleLabel('transcripts')).toBe('Transcripts, search and exports');
		expect(cliPermissionRuleLabel('workspace_read')).toBe('Workspace-wide reads');
		expect(cliPermissionRuleLabel('maintenance')).toBe('Workspace maintenance');
		expect(cliPermissionModeLabel('global')).toBe('Global');
		expect(cliPermissionModeLabel('full')).toBe('Full');
		expect(cliPermissionModeLabel('custom')).toBe('Custom');
		expect(cliPermissionModeLabel('off')).toBe('Off');
		expect(cliScopeLabel('this-executor')).toBe('This executor only');
		expect(cliScopeLabel('all-executors')).toBe('All executors');
	});
});
