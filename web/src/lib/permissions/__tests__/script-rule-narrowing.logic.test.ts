import { describe, expect, it } from 'vitest';
import { SCRIPT_PERMISSION_KEYS, scriptPreset } from '$shared/script-permissions';
import {
	clampScriptRules,
	effectiveScriptValue,
	narrowScriptValue,
} from '../script-rule-narrowing';
import { scriptLimitPolicy, scriptLimitRules } from '../script-limit';
import { scriptPolicyFixture } from '../../../test/script-policy';

describe('Script rule narrowing', () => {
	it('keeps the stricter of choice and limit', () => {
		expect(narrowScriptValue('allow', 'ask')).toBe('ask');
		expect(narrowScriptValue('ask', 'allow')).toBe('ask');
		expect(narrowScriptValue('deny', 'allow')).toBe('deny');
		expect(narrowScriptValue('allow', 'deny')).toBe('deny');
		expect(effectiveScriptValue('read_chats', 'allow')).toBe('allow');
	});

	it('narrows Standard to a Read-only ceiling', () => {
		const ceiling = scriptLimitPolicy('read-only');
		expect(clampScriptRules(scriptPreset('standard'), ceiling)).toEqual(scriptPreset('read-only'));
	});

	it('does not widen a saved Read-only cap under Privileged limits', () => {
		expect(clampScriptRules(scriptPreset('read-only'), scriptLimitPolicy('privileged'))).toEqual(
			scriptPreset('read-only'),
		);
	});

	it('treats rules missing from Custom as Deny', () => {
		const ceiling = scriptPolicyFixture('allow');
		expect(clampScriptRules({ read_chats: 'allow' }, ceiling)).toEqual({
			...scriptPreset('off'),
			read_chats: 'allow',
		});
		expect(scriptLimitRules({ rules: { run_child_chats: 'ask' } })).toEqual({
			...scriptPreset('off'),
			run_child_chats: 'ask',
		});
	});

	it('builds an effective policy from a limit with Off disabling every rule', () => {
		const privileged = scriptLimitPolicy('privileged');
		expect(privileged.enabled).toBe(true);
		expect(scriptLimitPolicy('standard')).toEqual(scriptPolicyFixture(scriptPreset('standard')));
		const off = scriptLimitPolicy('off');
		expect(off.enabled).toBe(false);
		expect(SCRIPT_PERMISSION_KEYS.every((key) => off.rules[key].value === 'deny')).toBe(true);
	});
});
