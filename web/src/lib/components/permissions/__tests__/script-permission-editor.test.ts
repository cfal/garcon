import { describe, expect, it } from 'vitest';
import { SCRIPT_PERMISSION_BUILT_INS } from '$shared/script-permission-parsing';
import {
	SCRIPT_PERMISSION_KEYS,
	type EffectiveScriptPolicy,
	type EffectiveScriptRule,
	type ScriptPermissionKey,
	type ScriptPermissionProfile,
	type ScriptProfileRules,
} from '$shared/script-permissions';
import {
	patchScriptRules,
	scriptDefaultGroups,
	scriptPermissionGroups,
	scriptPermissionModeLabel,
	scriptPermissionModes,
	stageScriptProfile,
} from '../script-permission-editor';
import type { PermissionEditorGroup, PermissionEditorRow } from '../permission-editor-types';

const defaults = Object.fromEntries(
	SCRIPT_PERMISSION_KEYS.map((key) => [key, SCRIPT_PERMISSION_BUILT_INS[key]]),
) as ScriptProfileRules;

type Constraint = NonNullable<EffectiveScriptRule['constraint']>;

function policy(constraints: Partial<Record<ScriptPermissionKey, Constraint>> = {}): EffectiveScriptPolicy {
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => {
		const constraint = constraints[key];
		return [key, {
			value: constraint ? 'deny' : defaults[key],
			globalValue: defaults[key],
			...(constraint ? { constraint } : {}),
		}];
	})) as EffectiveScriptPolicy;
}

function row<Value extends string>(
	groups: readonly PermissionEditorGroup<ScriptPermissionKey, Value>[],
	id: ScriptPermissionKey,
): PermissionEditorRow<ScriptPermissionKey, Value> {
	for (const group of groups) {
		const found = group.rows.find((item) => item.id === id);
		if (found) return found;
	}
	throw new Error(`Missing rule ${id}`);
}

describe('script permission editor helpers', () => {
	it('keeps composer mode names stable and uses dialog mode labels', () => {
		expect(scriptPermissionModeLabel('global')).toBe('Global');
		expect(scriptPermissionModeLabel('bypass')).toBe('Bypass');
		expect(scriptPermissionModes()).toEqual([
			{ value: 'global', label: 'Follow workspace' },
			{ value: 'custom', label: 'Custom' },
			{ value: 'off', label: 'Off' },
			{ value: 'bypass', label: 'Auto-allow Ask (Advanced)' },
		]);
	});

	it('keeps bypass, off, custom inheritance and constraints in preview groups', () => {
		const constrained = policy({ read_chat: 'executor-limit' });
		expect(row(scriptPermissionGroups('bypass', undefined, constrained, true), 'delete_chat').effective).toBe('Allow');
		expect(row(scriptPermissionGroups('bypass', undefined, constrained, true), 'read_chat').effective).toBe('Deny');
		expect(row(scriptPermissionGroups('off', undefined, constrained, true), 'chat_id').effective).toBe('Deny');
		expect(row(scriptPermissionGroups('custom', { send_message: 'ask' }, constrained, true), 'send_message').effective).toBe('Ask');
		const custom = row(scriptPermissionGroups('custom', undefined, constrained, true), 'read_chat');
		expect(custom.selection?.value).toBe('global');
		expect(custom.lockReason).toBe('Workspace reads are disabled for this executor.');
		expect(custom.selection?.options.map((option) => option.value)).toEqual(['global', 'allow', 'ask', 'deny']);
	});

	it('patches sparse rules atomically while skipping locked and unsupported rows', () => {
		expect(patchScriptRules(
			{ send_message: 'allow' },
			{ send_message: 'global', read_chat: 'allow', chat_id: 'ask' },
			(key) => key === 'read_chat',
		)).toEqual({});
		expect(patchScriptRules(undefined, { send_message: 'deny', read_chat: 'ask' })).toEqual({
			send_message: 'deny',
			read_chat: 'ask',
		});
	});

	it('stages concrete profile values and reports widening, diff and locked keys', () => {
		const profile: ScriptPermissionProfile = {
			id: '00000000-0000-4000-8000-000000000010',
			name: 'Support',
			rules: { ...defaults, read_chat: 'allow', schedule: 'allow', delete_chat: 'deny' },
		};
		const staged = stageScriptProfile(
			'global',
			{ read_chat_details: 'ask' },
			policy({ read_chat_details: 'executor-limit' }),
			profile,
		);
		expect(staged.skipped).toEqual(['read_chat_details']);
		expect(staged.widening).toBe(true);
		expect(staged.changes).toEqual([
			{ key: 'delete_chat', from: 'ask', to: 'deny', widening: false },
			{ key: 'schedule', from: 'ask', to: 'allow', widening: true },
			{ key: 'read_chat', from: 'deny', to: 'allow', widening: true },
			{ key: 'read_chat_details', from: 'deny', to: 'ask', widening: true },
		]);
		expect(staged.rules).toEqual({ ...profile.rules, read_chat_details: 'ask' });
		const inherited = stageScriptProfile('global', undefined, policy({ read_chat_details: 'executor-limit' }), profile);
		expect(inherited.rules.read_chat_details).toBeUndefined();
		expect(inherited.rules.send_message).toBe(defaults.send_message);
	});

	it('keeps an explicit denial when a profile grants a locked workspace read', () => {
		const limited = policy({ read_chat: 'executor-limit' });
		const allowed = { ...limited, read_chat: { ...limited.read_chat, globalValue: 'allow' as const } };
		const staged = stageScriptProfile('custom', { read_chat: 'deny' }, allowed, {
			id: 'admin', name: 'Admin', rules: { ...defaults, read_chat: 'allow' },
		});
		expect(staged.rules.read_chat).toBe('deny');
		expect(staged.changes).toEqual([]);
		expect(staged.widening).toBe(false);
		const lifted = { ...allowed, read_chat: { globalValue: 'allow', value: 'deny' } } as EffectiveScriptPolicy;
		expect(row(scriptPermissionGroups('custom', staged.rules, lifted, true), 'read_chat').effective).toBe('Deny');
	});

	it('builds default groups from complete profile rules', () => {
		const groups = scriptDefaultGroups({ ...defaults, read_chat: 'allow' });
		expect(row(groups, 'read_chat').selection).toEqual({
			value: 'allow',
			options: [
				{ value: 'allow', label: 'Allow' },
				{ value: 'ask', label: 'Ask' },
				{ value: 'deny', label: 'Deny' },
			],
		});
	});
});
