import {
	SCRIPT_PERMISSION_KEYS,
	SCRIPT_PRESETS,
	scriptPreset,
	type EffectiveScriptPolicy,
	type ScriptPermissions,
	type ScriptPreset,
	type ScriptRules,
} from '$shared/script-permissions';
import { clampScriptRules } from '$lib/permissions/script-rule-narrowing';

export {
	narrowScriptValue,
	effectiveScriptValue,
	clampScriptRules,
} from '$lib/permissions/script-rule-narrowing';

export type ChatScriptPickerChoice = 'executor' | ScriptPreset | 'custom';

export function chatScriptPresetSelection(
	preset: ScriptPreset,
	ceiling?: EffectiveScriptPolicy,
): ScriptPermissions | null {
	if (preset === 'off') return { mode: 'off' };
	if (!ceiling) return null;
	return {
		mode: 'custom',
		rules: clampScriptRules(scriptPreset(preset), ceiling),
	};
}

export function customScriptDraft(
	value: ScriptPermissions,
	ceiling: EffectiveScriptPolicy,
): ScriptRules {
	return Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => {
			if (value.mode === 'off') return [key, 'deny'];
			if (value.mode === 'executor') return [key, ceiling[key].value];
			return [key, value.rules?.[key] ?? 'allow'];
		}),
	) as ScriptRules;
}

export function customScriptSelection(
	rules: ScriptRules,
	ceiling: EffectiveScriptPolicy,
): ScriptPermissions {
	return { mode: 'custom', rules: clampScriptRules(rules, ceiling) };
}

function matchesRules(left: ScriptRules, right: ScriptRules): boolean {
	return SCRIPT_PERMISSION_KEYS.every((key) => left[key] === right[key]);
}

function completeRules(
	value: Extract<ScriptPermissions, { mode: 'custom' }>,
): ScriptRules | undefined {
	const rules = value.rules;
	if (!rules || !SCRIPT_PERMISSION_KEYS.every((key) => rules[key] !== undefined)) return;
	return Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, rules[key]])) as ScriptRules;
}

export function chatScriptPickerChoice(
	value: ScriptPermissions,
	ceiling?: EffectiveScriptPolicy,
): ChatScriptPickerChoice {
	if (value.mode !== 'custom') return value.mode;
	const rules = completeRules(value);
	if (!rules) return 'custom';
	if (matchesRules(rules, scriptPreset('off'))) return 'off';
	for (const preset of SCRIPT_PRESETS) {
		if (preset === 'off') continue;
		if (matchesRules(rules, clampScriptRules(scriptPreset(preset), ceiling))) return preset;
	}
	return 'custom';
}

export function sameChatScriptPermissions(
	left: ScriptPermissions,
	right: ScriptPermissions,
): boolean {
	if (left.mode !== right.mode) return false;
	if (left.mode !== 'custom' || right.mode !== 'custom') return true;
	return SCRIPT_PERMISSION_KEYS.every(
		(key) => (left.rules?.[key] ?? 'allow') === (right.rules?.[key] ?? 'allow'),
	);
}

export function sameEffectiveScriptPolicy(
	left: EffectiveScriptPolicy | undefined,
	right: EffectiveScriptPolicy | undefined,
): boolean {
	if (left === right) return true;
	if (!left || !right) return false;
	return SCRIPT_PERMISSION_KEYS.every(
		(key) => left[key].value === right[key].value && left[key].constraint === right[key].constraint,
	);
}

export const chatScriptTone: Record<ChatScriptPickerChoice, string> = {
	executor: 'bg-muted text-muted-foreground',
	off: 'bg-status-error/10 text-status-error-foreground',
	'read-only': 'bg-status-info/10 text-status-info-foreground',
	standard: 'bg-status-success/10 text-status-success-foreground',
	privileged: 'bg-status-warning/15 text-status-warning-foreground',
	custom: 'bg-secondary text-secondary-foreground',
};
