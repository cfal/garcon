import {
	SCRIPT_PERMISSION_KEYS,
	type EffectiveScriptPolicy,
	type ScriptPermissionKey,
	type ScriptPermissionValue,
	type ScriptPermissions,
	type ScriptPreset,
	type ScriptRules,
} from '$shared/script-permissions';
import { COMPOSER_SETTING_TONES } from '$lib/chat/composer/composer-controls';
import { scriptLimitRules } from '$lib/permissions/script-limit';
import { clampScriptRules } from '$lib/permissions/script-rule-narrowing';

export {
	narrowScriptValue,
	effectiveScriptValue,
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
	executor: COMPOSER_SETTING_TONES.agent,
	off: 'bg-status-error text-status-error-foreground border-status-error-border hover:bg-status-error/90',
	'read-only': COMPOSER_SETTING_TONES.info,
	standard: COMPOSER_SETTING_TONES.success,
	privileged: COMPOSER_SETTING_TONES.warning,
	custom: 'bg-tag-indigo text-tag-indigo-foreground border-tag-indigo-border hover:bg-tag-indigo/80',
};
