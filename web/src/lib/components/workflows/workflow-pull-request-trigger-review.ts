import type {
	PullRequestEventField,
	PullRequestTriggerConfig,
	PullRequestTriggerView,
} from '$shared/pull-request-trigger';
import { stableJsonStringify, type JsonValue } from '$shared/json';
import type {
	WorkflowBundle,
	WorkflowDefinition,
	WorkflowFieldType,
	WorkflowSchema,
} from '$shared/workflow-types';
import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
import { convertFields } from '$lib/workflows/fields/workflow-field-values.js';
import type { WorkflowSaveHeadReviewStatus } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';

export interface ReplacementBase {
	connectionId: string;
	triggerId: string;
	generation: number;
	config: PullRequestTriggerConfig;
	remainingFirings: number;
}

export type ReplacementReview =
	| (ReplacementBase & { phase: 'loading' })
	| (ReplacementBase & { phase: 'error'; message: string })
	| (ReplacementBase & {
			phase: 'ready';
			target: WorkflowPreparedRevision;
			oldBundle: WorkflowBundle | null;
			oldBundleUnavailable: boolean;
			notice: string | null;
	  });

export function reviewSnapshot(current: ReplacementBase): ReplacementBase {
	return {
		connectionId: current.connectionId,
		triggerId: current.triggerId,
		generation: current.generation,
		config: current.config,
		remainingFirings: current.remainingFirings,
	};
}

export function triggerMatchesSnapshot(
	current: PullRequestTriggerView | null,
	snapshot: ReplacementBase,
): boolean {
	return (
		Boolean(current) &&
		current!.id === snapshot.triggerId &&
		current!.generation === snapshot.generation &&
		current!.config.connectionId === snapshot.connectionId &&
		!current!.enabled
	);
}

export function triggerMatchesReview(
	connectionId: string,
	current: PullRequestTriggerView | null,
	active: ReplacementBase,
): boolean {
	return connectionId === active.connectionId && triggerMatchesSnapshot(current, active);
}

export function sameWorkflowRevision(left: WorkflowDefinition, right: WorkflowDefinition): boolean {
	return (
		left.definitionId === right.definitionId &&
		left.revision === right.revision &&
		left.bundleDigest === right.bundleDigest
	);
}

export type WorkflowHeadRelation = 'current' | 'changed' | 'missing';

export function workflowHeadRelation(
	target: WorkflowDefinition,
	head: WorkflowDefinition | null,
): WorkflowHeadRelation {
	if (head === null) return 'missing';
	if (sameWorkflowRevision(target, head)) return 'current';
	if (head.definitionId === target.definitionId && head.revision > target.revision)
		return 'changed';
	return 'missing';
}

export type ReviewHeadState = 'checking' | 'stale' | WorkflowHeadRelation;

export function reviewHeadState(
	status: WorkflowSaveHeadReviewStatus,
	head: WorkflowDefinition | null,
	target: WorkflowDefinition,
): ReviewHeadState {
	if (status === 'checking') return 'checking';
	const relation = workflowHeadRelation(target, head);
	if (relation !== 'current') return relation;
	if (status === 'current') return 'current';
	return status === 'stale' ? 'stale' : 'missing';
}

export function triggerInputRawValue(
	type: WorkflowFieldType | undefined,
	value: JsonValue | undefined,
): string {
	if (value === undefined) return '';
	if (type === 'json') return JSON.stringify(value) ?? '';
	return typeof value === 'string' ? value : (JSON.stringify(value) ?? '');
}

export type TriggerInputState =
	| { readonly kind: 'unused' }
	| { readonly kind: 'event'; readonly field: PullRequestEventField }
	| {
			readonly kind: 'fixed';
			readonly raw: string;
			readonly value: JsonValue | undefined;
			readonly valid: boolean;
	  };

export interface TriggerInputChange {
	readonly field: string;
	readonly before: TriggerInputState;
	readonly after: TriggerInputState;
}

function convertInput(
	type: WorkflowFieldType,
	raw: string,
): { readonly valid: boolean; readonly value: JsonValue | undefined } {
	const converted = convertFields({ value: type }, { value: raw });
	return converted.ok
		? { valid: true, value: converted.value.value }
		: { valid: false, value: undefined };
}

function priorInputState(
	config: PullRequestTriggerConfig,
	field: string,
	type: WorkflowFieldType | undefined,
): TriggerInputState {
	const event = config.eventInputs[field];
	if (event) return { kind: 'event', field: event };
	if (Object.hasOwn(config.fixedInputs, field)) {
		const value = config.fixedInputs[field];
		return { kind: 'fixed', raw: triggerInputRawValue(type, value), value, valid: true };
	}
	return { kind: 'unused' };
}

function currentInputState(
	schema: WorkflowSchema,
	field: string,
	fixed: Readonly<Record<string, string>>,
	mapping: Readonly<Partial<Record<string, PullRequestEventField>>>,
): TriggerInputState {
	const type = schema[field];
	if (!Object.hasOwn(schema, field) || type === undefined) return { kind: 'unused' };
	const event = Object.hasOwn(mapping, field) ? mapping[field] : undefined;
	if (event) return { kind: 'event', field: event };
	const raw = fixed[field] ?? '';
	const converted = convertInput(type, raw);
	return { kind: 'fixed', raw, value: converted.value, valid: converted.valid };
}

function sameJsonValue(left: JsonValue | undefined, right: JsonValue | undefined): boolean {
	if (left === undefined || right === undefined) return left === right;
	return stableJsonStringify(left) === stableJsonStringify(right);
}

function sameInputState(before: TriggerInputState, after: TriggerInputState): boolean {
	if (before.kind === 'unused') return after.kind === 'unused';
	if (before.kind === 'event') return after.kind === 'event' && before.field === after.field;
	if (after.kind !== 'fixed') return false;
	if (!after.valid) return before.raw === after.raw;
	return sameJsonValue(before.value, after.value);
}

export function triggerInputChanges(
	prior: PullRequestTriggerConfig,
	schema: WorkflowSchema,
	fixed: Readonly<Record<string, string>>,
	mapping: Readonly<Partial<Record<string, PullRequestEventField>>>,
): TriggerInputChange[] {
	const fields = [
		...new Set([
			...Object.keys(prior.fixedInputs),
			...Object.keys(prior.eventInputs),
			...Object.keys(schema),
		]),
	].sort();
	return fields.flatMap((field) => {
		const before = priorInputState(prior, field, schema[field]);
		const after = currentInputState(schema, field, fixed, mapping);
		return sameInputState(before, after) ? [] : [{ field, before, after }];
	});
}
