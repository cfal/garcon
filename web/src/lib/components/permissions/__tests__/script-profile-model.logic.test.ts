import { describe, expect, it } from 'vitest';
import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';
import type { ScriptPermissionProfile, ScriptProfileRules } from '$shared/script-permissions';
import {
	sameScriptProfileRules,
	scriptProfileDiff,
	scriptProfileNameError,
	scriptProfilesMatchingDefaults,
	uniqueScriptProfileName,
} from '../script-profile-model';

function rules(overrides: Partial<ScriptProfileRules> = {}): ScriptProfileRules {
	return {
		...Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, 'deny'])),
		...overrides,
	} as ScriptProfileRules;
}

function profile(id: string, name: string, values: ScriptProfileRules): ScriptPermissionProfile {
	return { id, name, rules: values };
}

const workspace = {
	builtInProfiles: [
		profile('read-only', 'Read-only', rules({ chat_id: 'allow' })),
		profile('user', 'User', rules({ chat_id: 'allow', send_message: 'allow' })),
		profile(
			'delegator',
			'Delegator',
			rules({ chat_id: 'allow', send_message: 'allow', start_chat: 'allow' }),
		),
		profile(
			'admin',
			'Admin',
			rules(
				Object.fromEntries(
					SCRIPT_PERMISSION_KEYS.map((key) => [key, 'allow']),
				) as ScriptProfileRules,
			),
		),
	],
	profiles: [
		profile(
			'11111111-1111-4111-8111-111111111111',
			'Support',
			rules({ chat_id: 'allow', read_chat: 'ask' }),
		),
	],
};

describe('script profile model', () => {
	it('compares complete rule maps and finds every exact match', () => {
		const defaults = rules({ chat_id: 'allow' });
		expect(sameScriptProfileRules(defaults, rules({ chat_id: 'allow' }))).toBe(true);
		expect(sameScriptProfileRules(defaults, rules({ chat_id: 'ask' }))).toBe(false);
		expect(scriptProfilesMatchingDefaults(defaults, workspace.builtInProfiles)).toEqual([
			workspace.builtInProfiles[0],
		]);
		const shared = rules({ send_message: 'allow' });
		const matches = scriptProfilesMatchingDefaults(shared, [
			profile('11111111-1111-4111-8111-111111111111', 'One', shared),
			profile('22222222-2222-4222-8222-222222222222', 'Two', { ...shared }),
		]);
		expect(matches.map((entry) => entry.name)).toEqual(['One', 'Two']);
		expect(scriptProfilesMatchingDefaults(shared, [])).toEqual([]);
	});

	it('splits changes into additions and restrictions in rule table order', () => {
		const current = rules({
			chat_id: 'deny',
			send_message: 'ask',
			read_chat: 'allow',
			fork_chat: 'allow',
		});
		const next = rules({
			chat_id: 'allow',
			send_message: 'allow',
			read_chat: 'ask',
			fork_chat: 'deny',
		});
		expect(scriptProfileDiff(current, next)).toEqual([
			{ rule: 'chat_id', from: 'deny', to: 'allow', direction: 'addition' },
			{ rule: 'send_message', from: 'ask', to: 'allow', direction: 'addition' },
			{ rule: 'read_chat', from: 'allow', to: 'ask', direction: 'restriction' },
			{ rule: 'fork_chat', from: 'allow', to: 'deny', direction: 'restriction' },
		]);
		expect(scriptProfileDiff(current, current)).toEqual([]);
	});

	it('validates trimmed names for length, controls, reserved names and duplicates', () => {
		expect(scriptProfileNameError('  Support  ', workspace, workspace.profiles[0]!.id)).toBeNull();
		expect(scriptProfileNameError('   ', workspace)).toBe('required');
		expect(scriptProfileNameError('a\nb', workspace)).toBe('control');
		expect(scriptProfileNameError('a'.repeat(65), workspace)).toBe('too-long');
		expect(scriptProfileNameError('é'.repeat(33), workspace)).toBe('too-long');
		expect(scriptProfileNameError('é'.repeat(32), workspace)).toBeNull();
		expect(scriptProfileNameError(' read-only ', workspace)).toBe('reserved');
		expect(scriptProfileNameError('ADMIN', workspace)).toBe('reserved');
		expect(scriptProfileNameError('support', workspace)).toBe('duplicate');
		expect(scriptProfileNameError('support', workspace, workspace.profiles[0]!.id)).toBeNull();
	});

	it('creates unique names with suffixes and byte-safe truncation', () => {
		expect(uniqueScriptProfileName('Support', ['User', 'support'])).toBe('Support 2');
		expect(uniqueScriptProfileName('Support', ['Support', 'Support 2'])).toBe('Support 3');
		const longName = 'é'.repeat(40);
		const result = uniqueScriptProfileName(longName, []);
		expect(new TextEncoder().encode(result).length).toBeLessThanOrEqual(64);
		const copy = uniqueScriptProfileName(longName, [longName], ' copy');
		expect(new TextEncoder().encode(copy).length).toBeLessThanOrEqual(64);
		expect(copy.endsWith(' copy')).toBe(true);
		const secondCopy = uniqueScriptProfileName(longName, [longName, copy], ' copy');
		expect(new TextEncoder().encode(secondCopy).length).toBeLessThanOrEqual(64);
		expect(secondCopy.endsWith(' copy 2')).toBe(true);
	});
});
