import {
	SCRIPT_PERMISSION_KEYS,
	type EffectiveScriptPolicy,
	type ScriptPermissionKey,
	type ScriptPermissionValue,
	type ScriptPermissions,
	type ScriptPreset,
	type ScriptRules,
} from '$shared/script-permissions';
import { scriptLimitRules } from '$lib/permissions/script-limit';
import { clampScriptRules } from '$lib/permissions/script-rule-narrowing';

export {
	narrowScriptValue,
	effectiveScriptValue,
	clampScriptRules,
} from '$lib/permissions/script-rule-narrowing';

export type ChatScriptPickerChoice = 'executor' | ScriptPreset | 'custom';

export function customScriptDraft(
	value: ScriptPermissions,
	ceiling: EffectiveScriptPolicy,
): Record<ScriptPermissionKey, ScriptPermissionValue> {
	if (value === 'executor') {
		return Object.fromEntries(
			SCRIPT_PERMISSION_KEYS.map((key) => [key, ceiling.rules[key].value]),
		) as Record<ScriptPermissionKey, ScriptPermissionValue>;
	}
	return scriptLimitRules(value);
}

export function customScriptSelection(
	rules: ScriptRules,
	ceiling: EffectiveScriptPolicy,
): ScriptPermissions {
	return { rules: clampScriptRules(rules, ceiling) };
}

export function chatScriptPickerChoice(value: ScriptPermissions): ChatScriptPickerChoice {
	return typeof value === 'string' ? value : 'custom';
}

export function sameChatScriptPermissions(
	left: ScriptPermissions,
	right: ScriptPermissions,
): boolean {
	if (typeof left === 'string' || typeof right === 'string') return left === right;
	return SCRIPT_PERMISSION_KEYS.every(
		(key) => (left.rules[key] ?? 'deny') === (right.rules[key] ?? 'deny'),
	);
}

export function sameEffectiveScriptPolicy(
	left: EffectiveScriptPolicy | undefined,
	right: EffectiveScriptPolicy | undefined,
): boolean {
	if (left === right) return true;
	if (!left || !right || left.enabled !== right.enabled) return false;
	return SCRIPT_PERMISSION_KEYS.every(
		(key) =>
			left.rules[key].value === right.rules[key].value &&
			left.rules[key].constraint === right.rules[key].constraint,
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
