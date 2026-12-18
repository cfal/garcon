import {
	type PreviewWorkflowScheduleUpdateRequest,
	type ScheduledPrompt,
	type ScheduledPromptScheduleInput,
	type UpdateWorkflowScheduleRequest,
	type WorkflowScheduleConfig,
} from '$shared/scheduled-prompts';
import { stableJsonStringify, type JsonObject, type JsonValue } from '$shared/json';
import type { WorkflowBudget, WorkflowBundle, WorkflowSchema, WorkflowTarget } from '$shared/workflow-types';
import {
	loadPinnedWorkflowBundle,
	type WorkflowDefinitionApi,
	type WorkflowPreparedRevision,
} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';

export interface StoredWorkflowSchedule {
	readonly id: string;
	readonly definitionId: string;
	readonly pinnedRevision: number;
	readonly enabled: boolean;
	readonly name?: string;
	readonly schedule: ScheduledPromptScheduleInput;
	readonly maxFirings: number;
	readonly target: WorkflowTarget;
	readonly inputs: JsonObject;
	readonly budget: WorkflowBudget;
	readonly nextRunAt: string;
}

export type StoredWorkflowScheduleResult =
	| { readonly ok: true; readonly value: StoredWorkflowSchedule }
	| { readonly ok: false; readonly issue: 'not-workflow' | 'exhausted' | 'invalid' };

export function storedWorkflowSchedule(prompt: ScheduledPrompt): StoredWorkflowScheduleResult {
	if (prompt.target.type !== 'published-workflow') return { ok: false, issue: 'not-workflow' };
	const target = prompt.target;
	const remaining = target.remainingFirings;
	if (remaining < 1) return { ok: false, issue: 'exhausted' };
	if (prompt.schedule.type === 'once' && remaining !== 1) return { ok: false, issue: 'invalid' };
	const schedule: ScheduledPromptScheduleInput = prompt.schedule.type === 'once'
		? { type: 'once', runAtUtc: prompt.schedule.nextRunAt }
		: {
				type: 'recurring',
				firstRunAtUtc: prompt.schedule.nextRunAt,
				intervalMinutes: prompt.schedule.intervalMinutes,
				endAtUtc: prompt.schedule.endAt,
			};
	return {
		ok: true,
		value: {
			id: prompt.id,
			definitionId: target.definitionId,
			pinnedRevision: target.revision,
			enabled: prompt.enabled,
			...(prompt.name === undefined ? {} : { name: prompt.name }),
			schedule,
			maxFirings: remaining,
			target: { ...target.target },
			inputs: target.inputs,
			budget: { ...target.budget },
			nextRunAt: prompt.schedule.nextRunAt,
		},
	};
}

function rawInputValue(type: WorkflowSchema[string] | undefined, value: JsonValue | undefined): string {
	if (value === undefined) return '';
	switch (type) {
		case 'number':
			return typeof value === 'number' ? String(value) : '';
		case 'boolean':
			return typeof value === 'boolean' ? String(value) : '';
		case 'json':
			return JSON.stringify(value) ?? '';
		default:
			return typeof value === 'string' ? value : '';
	}
}

export function initialWorkflowInputValues(
	schema: WorkflowSchema | null,
	stored: JsonObject,
): Record<string, string> {
	const values: Record<string, string> = {};
	for (const [field, type] of Object.entries(schema ?? {})) {
		values[field] = rawInputValue(type, stored[field]);
	}
	return values;
}

export function displayWorkflowInputValue(value: JsonValue | undefined): string | null {
	if (value === undefined) return null;
	return typeof value === 'string' ? value : (JSON.stringify(value) ?? '');
}

export function removedWorkflowInputs(schema: WorkflowSchema | null, stored: JsonObject): string[] {
	const declared = schema ?? {};
	return Object.keys(stored).filter((field) => !(field in declared));
}

export interface WorkflowScheduleUpdateProposal {
	readonly id: string;
	readonly expectedWorkflowRevision: number;
	readonly config: WorkflowScheduleConfig;
}

export interface WorkflowScheduleUpdateBinding {
	readonly proposal: WorkflowScheduleUpdateProposal;
	readonly expectedRevision: number;
}

export function workflowScheduleUpdateBinding(
	proposal: WorkflowScheduleUpdateProposal,
	expectedRevision: number,
): WorkflowScheduleUpdateBinding {
	return { proposal, expectedRevision };
}

export function buildWorkflowScheduleUpdateProposal(input: {
	readonly stored: StoredWorkflowSchedule;
	readonly prepared: WorkflowPreparedRevision;
	readonly target: WorkflowTarget;
	readonly maxLaunches: number | undefined;
	readonly inputs: JsonObject;
	readonly inputBytes: number;
	readonly maxInputBytes: number;
}): WorkflowScheduleUpdateProposal | null {
	const { stored, prepared, target, maxLaunches, inputs, inputBytes, maxInputBytes } = input;
	if (prepared.revision.definitionId !== stored.definitionId || !prepared.program) return null;
	if (!target.agentId || !target.projectPath.trim()) return null;
	if (maxLaunches === undefined || !Number.isSafeInteger(maxLaunches) || maxLaunches < 1) return null;
	if (inputBytes > maxInputBytes) return null;
	return {
		id: stored.id,
		expectedWorkflowRevision: stored.pinnedRevision,
		config: {
			definitionId: prepared.revision.definitionId,
			revision: prepared.revision.revision,
			target: { ...target, projectPath: target.projectPath.trim() },
			inputs,
			budget: { maxLaunches },
			schedule: stored.schedule,
			maxFirings: stored.maxFirings,
			...(stored.name === undefined ? {} : { name: stored.name }),
		},
	};
}

export function previewWorkflowScheduleUpdateRequest(
	proposal: WorkflowScheduleUpdateProposal,
	expectedRevision: number,
): PreviewWorkflowScheduleUpdateRequest {
	return { ...proposal, expectedRevision };
}

export function updateWorkflowScheduleRequest(
	proposal: WorkflowScheduleUpdateProposal,
	expectedRevision: number,
	configDigest: string,
): UpdateWorkflowScheduleRequest {
	return { ...proposal, expectedRevision, configDigest };
}

export type WorkflowScheduleSync =
	| { readonly kind: 'unchanged' }
	| { readonly kind: 'advanced'; readonly stored: StoredWorkflowSchedule }
	| { readonly kind: 'exhausted' }
	| { readonly kind: 'missing' }
	| { readonly kind: 'conflict' };

function sameScheduleShape(current: ScheduledPrompt, stored: StoredWorkflowSchedule): boolean {
	if (current.target.type !== 'published-workflow') return false;
	const target = current.target;
	if (target.definitionId !== stored.definitionId || target.revision !== stored.pinnedRevision) return false;
	if ((current.name ?? undefined) !== (stored.name ?? undefined)) return false;
	if (current.enabled !== stored.enabled) return false;
	if (stableJsonStringify(target.target) !== stableJsonStringify(stored.target)) return false;
	if (stableJsonStringify(target.inputs) !== stableJsonStringify(stored.inputs)) return false;
	if (stableJsonStringify(target.budget) !== stableJsonStringify(stored.budget)) return false;
	if (current.schedule.type !== stored.schedule.type) return false;
	if (current.schedule.type === 'recurring' && stored.schedule.type === 'recurring') {
		return current.schedule.intervalMinutes === stored.schedule.intervalMinutes &&
			current.schedule.endAt === stored.schedule.endAtUtc;
	}
	return true;
}

export function syncStoredWorkflowSchedule(
	current: ScheduledPrompt | undefined,
	stored: StoredWorkflowSchedule,
): WorkflowScheduleSync {
	if (!current) return { kind: 'missing' };
	if (!sameScheduleShape(current, stored)) return { kind: 'conflict' };
	const remaining = current.target.type === 'published-workflow' ? current.target.remainingFirings : 0;
	if (remaining < 1) return { kind: 'exhausted' };
	if (current.schedule.nextRunAt === stored.nextRunAt && remaining === stored.maxFirings) {
		return { kind: 'unchanged' };
	}
	const refreshed = storedWorkflowSchedule(current);
	return refreshed.ok ? { kind: 'advanced', stored: refreshed.value } : { kind: 'exhausted' };
}

export function scheduleReflectsProposal(
	prompt: ScheduledPrompt,
	proposal: WorkflowScheduleUpdateProposal,
): boolean {
	const config = proposal.config;
	if (prompt.id !== proposal.id || prompt.target.type !== 'published-workflow') return false;
	const target = prompt.target;
	if (target.definitionId !== config.definitionId || target.revision !== config.revision) return false;
	if ((prompt.name ?? undefined) !== (config.name ?? undefined)) return false;
	if (stableJsonStringify(target.target) !== stableJsonStringify(config.target)) return false;
	if (stableJsonStringify(target.inputs) !== stableJsonStringify(config.inputs)) return false;
	if (stableJsonStringify(target.budget) !== stableJsonStringify(config.budget)) return false;
	if (target.remainingFirings > config.maxFirings) return false;
	if (prompt.schedule.type !== config.schedule.type) return false;
	if (prompt.schedule.type === 'recurring' && config.schedule.type === 'recurring') {
		return prompt.schedule.intervalMinutes === config.schedule.intervalMinutes &&
			prompt.schedule.endAt === config.schedule.endAtUtc;
	}
	return true;
}

export const MAX_PINNED_DETAIL_PAGES = 20;

export async function loadPinnedRevisionBundle(
	api: Pick<WorkflowDefinitionApi, 'detail' | 'bundle'>,
	definitionId: string,
	revision: number,
	signal: AbortSignal,
): Promise<WorkflowBundle> {
	let cursor: string | undefined;
	const seenCursors = new Set<string>();
	for (let page = 0; page < MAX_PINNED_DETAIL_PAGES; page += 1) {
		signal.throwIfAborted();
		const response = await api.detail(definitionId, cursor, signal);
		signal.throwIfAborted();
		const match = response.revisions.find(
			(entry) => entry.definitionId === definitionId && entry.revision === revision,
		) ?? (response.definition.definitionId === definitionId && response.definition.revision === revision
			? response.definition
			: undefined);
		if (match) return loadPinnedWorkflowBundle(api.bundle, match.bundleDigest, signal);
		const next = response.nextCursor;
		if (typeof next !== 'string' || next.length === 0 || seenCursors.has(next)) {
			throw new Error(`Workflow save ${revision} was not found.`);
		}
		seenCursors.add(next);
		cursor = next;
	}
	throw new Error(`Workflow save ${revision} was not found.`);
}
