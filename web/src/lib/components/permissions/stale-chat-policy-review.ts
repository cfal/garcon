import type {
	EffectiveScriptPolicy,
	EffectiveScriptRule,
	ScriptPermissionKey,
	ScriptPermissionValue,
	ScriptPermissions,
	ScriptRuleOverride,
} from '$shared/script-permissions';
import { SCRIPT_PERMISSION_KEYS } from '$shared/script-permissions';

export type ScriptPolicyConstraint = NonNullable<EffectiveScriptRule['constraint']>;
export type ScriptPolicyMode = ScriptPermissions['mode'];
export type StaleChoiceResolution = 'draft' | 'refreshed';
export type StaleChangeReason = 'default' | 'constraint' | 'base';

export interface ScriptPolicyBaseline {
	readonly saved: ScriptPermissions;
	readonly effective: EffectiveScriptPolicy;
	readonly revision?: string;
}

export interface StaleChatPolicyDraft {
	readonly mode: ScriptPolicyMode;
	readonly rules?: ScriptPermissions['rules'];
}

export interface StaleChatPolicyState {
	readonly saved: ScriptPermissions;
	readonly effective: EffectiveScriptPolicy;
	readonly policyRevision?: string;
}

export interface StaleChatPolicyResolutions {
	readonly mode?: StaleChoiceResolution;
	readonly rules: Partial<Record<ScriptPermissionKey, StaleChoiceResolution>>;
}

export interface StaleDefaultChange {
	readonly key: ScriptPermissionKey;
	readonly from: ScriptPermissionValue;
	readonly to: ScriptPermissionValue;
}

export interface StaleConstraintChange {
	readonly key: ScriptPermissionKey;
	readonly from?: ScriptPolicyConstraint;
	readonly to?: ScriptPolicyConstraint;
}

export interface StaleBaseChange {
	readonly key: ScriptPermissionKey;
	readonly from: ScriptRuleOverride;
	readonly to: ScriptRuleOverride;
}

export interface StaleOverlap {
	readonly key: ScriptPermissionKey;
	readonly draft: ScriptRuleOverride;
	readonly refreshed: ScriptRuleOverride;
	readonly locked: boolean;
	readonly constraint?: ScriptPolicyConstraint;
	readonly reasons: readonly StaleChangeReason[];
}

export interface StaleLockedChoice {
	readonly key: ScriptPermissionKey;
	readonly choice: ScriptRuleOverride;
	readonly refreshed: ScriptRuleOverride;
	readonly constraint: ScriptPolicyConstraint;
	readonly conflict: boolean;
}

export interface ScriptAccessChange {
	readonly widening: boolean;
	readonly key: ScriptPermissionKey;
	readonly from: ScriptPermissionValue;
	readonly to: ScriptPermissionValue;
}

export interface StaleChatPolicyReview {
	readonly modeChanged?: { readonly from: ScriptPolicyMode; readonly to: ScriptPolicyMode };
	readonly modeOverlap?: { readonly draft: ScriptPolicyMode; readonly refreshed: ScriptPolicyMode };
	readonly defaults: readonly StaleDefaultChange[];
	readonly constraints: readonly StaleConstraintChange[];
	readonly base: readonly StaleBaseChange[];
	readonly overlaps: readonly StaleOverlap[];
	readonly locked: readonly StaleLockedChoice[];
	readonly widening: readonly ScriptAccessChange[];
	readonly unresolved: boolean;
	readonly signature: string;
	readonly rebased: {
		readonly mode: ScriptPolicyMode;
		readonly rules: NonNullable<ScriptPermissions['rules']>;
	};
}

function savedChoice(policy: ScriptPermissions, key: ScriptPermissionKey): ScriptRuleOverride {
	return policy.mode === 'custom' ? (policy.rules?.[key] ?? 'global') : 'global';
}

function retainedChoice(
	rules: ScriptPermissions['rules'],
	key: ScriptPermissionKey,
): ScriptRuleOverride {
	return rules?.[key] ?? 'global';
}

export function unconstrainedValue(
	mode: ScriptPolicyMode,
	rules: ScriptPermissions['rules'],
	policy: EffectiveScriptPolicy,
	key: ScriptPermissionKey,
): ScriptPermissionValue {
	const { globalValue } = policy[key];
	const choice = mode === 'custom' ? (rules?.[key] ?? 'global') : 'global';
	const saved = mode === 'custom' && choice !== 'global' ? choice : globalValue;
	return mode === 'off'
		? 'deny'
		: mode === 'bypass' && saved === 'ask'
			? 'allow'
			: saved;
}

function permissionRank(value: ScriptPermissionValue): number {
	return value === 'allow' ? 2 : value === 'ask' ? 1 : 0;
}

export function compareUnconstrainedAccess(
	before: StaleChatPolicyDraft,
	after: StaleChatPolicyDraft,
	policy: EffectiveScriptPolicy,
): ScriptAccessChange[] {
	const changes: ScriptAccessChange[] = [];
	for (const key of SCRIPT_PERMISSION_KEYS) {
		const from = unconstrainedValue(before.mode, before.rules, policy, key);
		const to = unconstrainedValue(after.mode, after.rules, policy, key);
		if (from !== to) changes.push({ key, from, to, widening: permissionRank(to) > permissionRank(from) });
	}
	return changes;
}

export function emptyStaleResolutions(): StaleChatPolicyResolutions {
	return { rules: {} };
}

export function reviewStaleChatPolicy(
	draft: StaleChatPolicyDraft,
	base: ScriptPolicyBaseline,
	state: StaleChatPolicyState,
	resolutions: StaleChatPolicyResolutions,
): StaleChatPolicyReview {
	const defaults: StaleDefaultChange[] = [];
	const constraints: StaleConstraintChange[] = [];
	const baseChanges: StaleBaseChange[] = [];
	const defaultChanged = new Set<ScriptPermissionKey>();
	const constraintChanged = new Set<ScriptPermissionKey>();
	const baseChanged = new Set<ScriptPermissionKey>();

	for (const key of SCRIPT_PERMISSION_KEYS) {
		if (base.effective[key].globalValue !== state.effective[key].globalValue) {
			defaultChanged.add(key);
			defaults.push({
				key,
				from: base.effective[key].globalValue,
				to: state.effective[key].globalValue,
			});
		}
		const oldConstraint = base.effective[key].constraint;
		const newConstraint = state.effective[key].constraint;
		if (oldConstraint !== newConstraint) {
			constraintChanged.add(key);
			constraints.push({
				key,
				...(oldConstraint ? { from: oldConstraint } : {}),
				...(newConstraint ? { to: newConstraint } : {}),
			});
		}
		const oldChoice = savedChoice(base.saved, key);
		const refreshedChoice = savedChoice(state.saved, key);
		if (oldChoice !== refreshedChoice) {
			baseChanged.add(key);
			baseChanges.push({ key, from: oldChoice, to: refreshedChoice });
		}
	}

	const draftEdits = new Map<ScriptPermissionKey, ScriptRuleOverride>();
	for (const key of SCRIPT_PERMISSION_KEYS) {
		const choice = retainedChoice(draft.rules, key);
		if (draft.mode === 'custom' && choice !== savedChoice(base.saved, key)) draftEdits.set(key, choice);
	}

	const refreshedModeChanged = base.saved.mode !== state.saved.mode;
	const modeChanged = refreshedModeChanged
		? { from: base.saved.mode, to: state.saved.mode }
		: undefined;
	const draftModeEdited = draft.mode !== base.saved.mode || draftEdits.size > 0;
	const modeOverlap =
		refreshedModeChanged && draftModeEdited && draft.mode !== state.saved.mode
			? { draft: draft.mode, refreshed: state.saved.mode }
			: undefined;

	let rebasedMode: ScriptPolicyMode;
	if (modeOverlap) {
		rebasedMode = resolutions.mode === 'refreshed' ? state.saved.mode : draft.mode;
	} else if (refreshedModeChanged) {
		rebasedMode = state.saved.mode;
	} else {
		rebasedMode = draft.mode;
	}

	const overlaps: StaleOverlap[] = [];
	const locked: StaleLockedChoice[] = [];
	const rebasedRules: NonNullable<ScriptPermissions['rules']> = {};

	for (const key of SCRIPT_PERMISSION_KEYS) {
		const choice = retainedChoice(draft.rules, key);
		const refreshedChoice = savedChoice(state.saved, key);
		const reasons: StaleChangeReason[] = [];
		if (defaultChanged.has(key)) reasons.push('default');
		if (constraintChanged.has(key)) reasons.push('constraint');
		if (baseChanged.has(key)) reasons.push('base');
		const edited = rebasedMode === 'custom' && draftEdits.has(key);
		const constraint = state.effective[key].constraint;
		const needsChoice = edited && reasons.length > 0 && choice !== refreshedChoice;
		if (needsChoice) {
			const overlap: StaleOverlap = {
				key,
				draft: choice,
				refreshed: refreshedChoice,
				locked: !!constraint,
				...(constraint ? { constraint } : {}),
				reasons,
			};
			overlaps.push(overlap);
		}
		const keepEdit = edited && (!needsChoice || resolutions.rules[key] === 'draft');
		const next = keepEdit ? choice : refreshedChoice;
		if (next !== 'global') rebasedRules[key] = next;
		if (rebasedMode === 'custom' && constraint && (constraintChanged.has(key) || edited || refreshedChoice !== choice)) {
			locked.push({
				key,
				choice: next,
				refreshed: refreshedChoice,
				constraint,
				conflict: refreshedChoice !== next,
			});
		}
	}

	const unresolved =
		(!!modeOverlap && !resolutions.mode) ||
		overlaps.some((overlap) => !resolutions.rules[overlap.key]);

	const widening = compareUnconstrainedAccess(
		state.saved,
		{ mode: rebasedMode, rules: rebasedRules },
		state.effective,
	).filter((change) => change.widening);

	const signature = [
		state.policyRevision ?? '',
		draft.mode,
		base.saved.mode,
		state.saved.mode,
		...SCRIPT_PERMISSION_KEYS.map((key) => `d:${key}=${retainedChoice(draft.rules, key)}`),
		...SCRIPT_PERMISSION_KEYS.map(
			(key) =>
				`o:${key}=${savedChoice(base.saved, key)}/${base.effective[key].globalValue}/${base.effective[key].constraint ?? ''}`,
		),
		...SCRIPT_PERMISSION_KEYS.map(
			(key) =>
				`n:${key}=${savedChoice(state.saved, key)}/${state.effective[key].globalValue}/${state.effective[key].constraint ?? ''}`,
		),
		resolutions.mode ?? '',
		...overlaps.map((overlap) => `r:${overlap.key}=${resolutions.rules[overlap.key] ?? ''}`),
	].join('|');

	return {
		...(modeChanged ? { modeChanged } : {}),
		...(modeOverlap ? { modeOverlap } : {}),
		defaults,
		constraints,
		base: baseChanges,
		overlaps,
		locked,
		widening,
		unresolved,
		signature,
		rebased: { mode: rebasedMode, rules: rebasedRules },
	};
}
