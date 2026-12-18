import {
	SCRIPT_PERMISSION_KEYS,
	type ScriptPermissionKey,
	type ScriptPermissionProfile,
	type ScriptPermissionValue,
	type ScriptProfileRules,
	type WorkspaceScriptPolicySnapshot,
} from '$shared/script-permissions';

export interface ScriptProfileRuleChange {
	readonly rule: ScriptPermissionKey;
	readonly from: ScriptPermissionValue;
	readonly to: ScriptPermissionValue;
	readonly direction: 'addition' | 'restriction';
}

export type ScriptProfileNameError = 'required' | 'too-long' | 'control' | 'reserved' | 'duplicate';

const maxProfileNameBytes = 64;
const encoder = new TextEncoder();
const permissiveness: Record<ScriptPermissionValue, number> = { deny: 0, ask: 1, allow: 2 };

function hasControlCharacter(value: string): boolean {
	for (let index = 0; index < value.length; index += 1) {
		const code = value.charCodeAt(index);
		if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true;
	}
	return false;
}

export function sameScriptProfileRules(
	left: ScriptProfileRules,
	right: ScriptProfileRules,
): boolean {
	return SCRIPT_PERMISSION_KEYS.every((key) => left[key] === right[key]);
}

export function scriptProfilesMatchingDefaults(
	defaults: ScriptProfileRules,
	profiles: readonly ScriptPermissionProfile[],
): ScriptPermissionProfile[] {
	return profiles.filter((profile) => sameScriptProfileRules(profile.rules, defaults));
}

export function scriptProfileDiff(
	current: ScriptProfileRules,
	next: ScriptProfileRules,
): ScriptProfileRuleChange[] {
	const changes: ScriptProfileRuleChange[] = [];
	for (const rule of SCRIPT_PERMISSION_KEYS) {
		const from = current[rule];
		const to = next[rule];
		if (from === to) continue;
		changes.push({
			rule,
			from,
			to,
			direction: permissiveness[to] > permissiveness[from] ? 'addition' : 'restriction',
		});
	}
	return changes;
}

export function scriptProfileNameError(
	rawName: string,
	workspace: Pick<WorkspaceScriptPolicySnapshot, 'builtInProfiles' | 'profiles'>,
	currentId?: string,
): ScriptProfileNameError | null {
	const name = rawName.trim();
	if (name.length === 0) return 'required';
	if (hasControlCharacter(name)) return 'control';
	if (encoder.encode(name).length > maxProfileNameBytes) return 'too-long';
	const normalized = name.toLowerCase();
	if (
		workspace.builtInProfiles.some((profile) => profile.name.trim().toLowerCase() === normalized)
	) {
		return 'reserved';
	}
	if (
		workspace.profiles.some(
			(profile) => profile.id !== currentId && profile.name.trim().toLowerCase() === normalized,
		)
	) {
		return 'duplicate';
	}
	return null;
}

function truncateProfileName(value: string, maxBytes: number): string {
	let result = '';
	let bytes = 0;
	for (const character of value) {
		const size = encoder.encode(character).length;
		if (bytes + size > maxBytes) break;
		result += character;
		bytes += size;
	}
	return result.trimEnd();
}

export function uniqueScriptProfileName(
	preferred: string,
	existing: readonly string[],
	suffix = '',
): string {
	const taken = new Set(existing.map((name) => name.trim().toLowerCase()));
	const base = preferred.trim();
	for (let index = 1; index <= 99; index += 1) {
		const number = index === 1 ? '' : ` ${index}`;
		const tail = `${suffix}${number}`;
		const budget = maxProfileNameBytes - encoder.encode(tail).length;
		const candidate = `${truncateProfileName(base, budget)}${tail}`.trim();
		if (candidate.length > 0 && !taken.has(candidate.toLowerCase())) return candidate;
	}
	return truncateProfileName(base, maxProfileNameBytes);
}
