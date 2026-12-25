import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	type EffectiveScriptPolicy,
	type ScriptPermissionKey,
	type ScriptPermissionValue,
} from '$shared/script-permissions';

export function scriptPolicyFixture(
	value:
		ScriptPermissionValue | Partial<Record<ScriptPermissionKey, ScriptPermissionValue>> = 'allow',
	options: { enabled?: boolean } = {},
): EffectiveScriptPolicy {
	const values =
		typeof value === 'string'
			? (Object.fromEntries(SCRIPT_PERMISSION_KEYS.map((key) => [key, value])) as Record<
					ScriptPermissionKey,
					ScriptPermissionValue
				>)
			: ({ ...scriptPreset('privileged'), ...value } as Record<
					ScriptPermissionKey,
					ScriptPermissionValue
				>);
	const enabled = options.enabled ?? Object.values(values).some((choice) => choice !== 'deny');
	return {
		enabled,
		rules: Object.fromEntries(
			SCRIPT_PERMISSION_KEYS.map((key) => [key, { value: values[key] }]),
		) as EffectiveScriptPolicy['rules'],
	};
}
