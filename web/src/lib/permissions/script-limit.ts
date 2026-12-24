import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	type EffectiveScriptPolicy,
	type ScriptLimit,
	type ScriptPermissionKey,
	type ScriptPermissionValue,
	type ScriptPreset,
} from '$shared/script-permissions';

export function scriptLimitRules(
	limit: ScriptLimit,
): Record<ScriptPermissionKey, ScriptPermissionValue> {
	if (typeof limit === 'string') {
		const preset = scriptPreset(limit);
		return Object.fromEntries(
			SCRIPT_PERMISSION_KEYS.map((key) => [key, preset[key] ?? 'deny']),
		) as Record<ScriptPermissionKey, ScriptPermissionValue>;
	}
	return Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => [key, limit.rules[key] ?? 'deny']),
	) as Record<ScriptPermissionKey, ScriptPermissionValue>;
}

export function scriptLimitPreset(limit: ScriptLimit): ScriptPreset | 'custom' {
	return typeof limit === 'string' ? limit : 'custom';
}

export function copyScriptLimit(limit: ScriptLimit): ScriptLimit {
	return typeof limit === 'string' ? limit : { rules: { ...limit.rules } };
}

export function scriptLimitPolicy(limit: ScriptLimit): EffectiveScriptPolicy {
	const values = scriptLimitRules(limit);
	return {
		enabled: limit !== 'off',
		rules: Object.fromEntries(
			SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: values[key] }]),
		) as EffectiveScriptPolicy['rules'],
	};
}
