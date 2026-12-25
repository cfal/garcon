import {
	SCRIPT_PERMISSION_KEYS,
	type EffectiveScriptPolicy,
	type ScriptPermissionKey,
	type ScriptPermissionValue,
	type ScriptRules,
} from '$shared/script-permissions';

const accessRank: Record<ScriptPermissionValue, number> = {
	deny: 0,
	ask: 1,
	allow: 2,
};

export function narrowScriptValue(
	choice: ScriptPermissionValue,
	limit: ScriptPermissionValue,
): ScriptPermissionValue {
	return accessRank[choice] <= accessRank[limit] ? choice : limit;
}

export function effectiveScriptValue(
	key: ScriptPermissionKey,
	choice: ScriptPermissionValue,
	ceiling?: EffectiveScriptPolicy,
): ScriptPermissionValue {
	return ceiling ? narrowScriptValue(choice, ceiling.rules[key].value) : choice;
}

export function clampScriptRules(
	rules: ScriptRules,
	ceiling?: EffectiveScriptPolicy,
): Record<ScriptPermissionKey, ScriptPermissionValue> {
	return Object.fromEntries(
		SCRIPT_PERMISSION_KEYS.map((key) => [
			key,
			effectiveScriptValue(key, rules[key] ?? 'deny', ceiling),
		]),
	) as Record<ScriptPermissionKey, ScriptPermissionValue>;
}
