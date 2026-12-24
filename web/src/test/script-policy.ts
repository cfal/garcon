import {
	SCRIPT_PERMISSION_KEYS,
	scriptPreset,
	type ChatScriptPolicySnapshot,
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

export function scriptSnapshotFixture(
	overrides: Partial<ChatScriptPolicySnapshot> = {},
): ChatScriptPolicySnapshot {
	return {
		chatId: '1700000000000001',
		transcriptViewId: '3502b645-222b-49d2-ac39-1c91f9fb1174',
		agentOwnershipEpoch: 'epoch-1',
		policyRevision: '1',
		chatScriptPermissions: 'executor',
		ceiling: scriptPolicyFixture('allow'),
		effective: scriptPolicyFixture('allow'),
		approval: null,
		sessionGrants: [],
		activities: [],
		...overrides,
	};
}
