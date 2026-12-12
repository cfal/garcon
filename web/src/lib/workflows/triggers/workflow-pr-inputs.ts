import type { PullRequestEventField, PullRequestTriggerConfig } from '$shared/pull-request-trigger';
import type { WorkflowFieldType, WorkflowSchema } from '$shared/workflow-types';
import { convertFields } from '../fields/workflow-field-values.js';

type TriggerInputs = Pick<PullRequestTriggerConfig, 'fixedInputs' | 'eventInputs'>;

export const WORKFLOW_PR_EVENT_FIELDS = ['repository', 'number', 'observedHead'] as const satisfies readonly PullRequestEventField[];

export function compatiblePullRequestInputs(type: WorkflowFieldType): readonly PullRequestEventField[] {
	return WORKFLOW_PR_EVENT_FIELDS.filter((field) => type === 'json' || type === (field === 'number' ? 'number' : 'text'));
}

export function suggestedPullRequestInputs(schema: WorkflowSchema): Partial<Record<string, PullRequestEventField>> {
	if (schema.repository !== 'text' || schema.number !== 'number' || schema.observed_head !== 'text') return {};
	return { repository: 'repository', number: 'number', observed_head: 'observedHead' };
}

export function workflowPullRequestInputs(
	schema: WorkflowSchema,
	values: Readonly<Record<string, string>>,
	mapping: Readonly<Partial<Record<string, PullRequestEventField>>>,
): { ok: true; value: TriggerInputs } | { ok: false; field: string } {
	const eventInputs: TriggerInputs['eventInputs'] = {};
	const fixed: WorkflowSchema = {};
	for (const [name, type] of Object.entries(schema)) {
		const event = Object.hasOwn(mapping, name) ? mapping[name] : undefined;
		if (event === undefined) {
			Object.defineProperty(fixed, name, { value: type, enumerable: true });
			continue;
		}
		if (!compatiblePullRequestInputs(type).includes(event)) return { ok: false, field: name };
		Object.defineProperty(eventInputs, name, { value: event, enumerable: true });
		if (Object.keys(eventInputs).length > WORKFLOW_PR_EVENT_FIELDS.length) return { ok: false, field: name };
	}
	const parsed = convertFields(fixed, values);
	return parsed.ok ? { ok: true, value: { fixedInputs: parsed.value, eventInputs } } : parsed;
}
