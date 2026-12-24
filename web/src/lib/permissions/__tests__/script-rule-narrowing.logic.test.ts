import { describe, expect, it } from 'vitest';
import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	type EffectiveScriptPolicy,
	type ScriptRules,
} from '$shared/script-permissions';
import {
	clampScriptRules,
	effectiveScriptValue,
	narrowScriptValue,
} from '../script-rule-narrowing';

function ceiling(rules: ScriptRules): EffectiveScriptPolicy {
	return Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: rules[key] }]),
	) as EffectiveScriptPolicy;
}

describe('Script rule narrowing', () => {
	it('keeps the stricter of choice and limit', () => {
		expect(narrowScriptValue('allow', 'ask')).toBe('ask');
		expect(narrowScriptValue('ask', 'allow')).toBe('ask');
		expect(narrowScriptValue('deny', 'allow')).toBe('deny');
		expect(narrowScriptValue('allow', 'deny')).toBe('deny');
		expect(effectiveScriptValue('read_chat', 'allow')).toBe('allow');
	});

	it('narrows Standard to a Read-only ceiling', () => {
		expect(clampScriptRules(scriptPreset('standard'), ceiling(scriptPreset('read-only')))).toEqual(
			scriptPreset('read-only'),
		);
	});

	it('does not widen a saved Read-only cap under Privileged limits', () => {
		expect(clampScriptRules(scriptPreset('read-only'), ceiling(scriptPreset('privileged')))).toEqual(
			scriptPreset('read-only'),
		);
	});
});
