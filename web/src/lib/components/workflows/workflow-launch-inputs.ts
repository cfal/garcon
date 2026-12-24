import type { JsonObject } from '$shared/json';
import {
	isWorkflowModelSpec,
	isWorkflowProjectSpec,
	type WorkflowAction,
	type WorkflowRunDefaults,
	type WorkflowSchema,
} from '$shared/workflow-types';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { roleModelAvailable } from './workflow-role-model.js';

export function launchValues(
	schema: WorkflowSchema,
	defaults?: WorkflowRunDefaults,
	previous: JsonObject = {},
): Record<string, string> {
	const entries: [string, string][] = [];
	for (const [name, type] of Object.entries(schema)) {
		const value = Object.hasOwn(previous, name) ? previous[name] : defaults?.inputDefaults?.[name];
		if (value === undefined) continue;
		if (
			type === 'model'
				? isWorkflowModelSpec(value)
				: type === 'project' || typeof type === 'object'
					? isWorkflowProjectSpec(value)
					: type === 'json' || typeof value === (type === 'text' ? 'string' : type)
		) {
			entries.push([
				name,
				type === 'text' || type === 'number' || type === 'boolean'
					? String(value)
					: JSON.stringify(value),
			]);
		}
	}
	return Object.fromEntries(entries);
}

function parseSelection(raw?: string): unknown {
	if (!raw) return;
	try {
		return JSON.parse(raw);
	} catch {
		return;
	}
}

export function modelValue(raw?: string) {
	const value = parseSelection(raw);
	return isWorkflowModelSpec(value) ? value : undefined;
}

export function projectValue(raw?: string) {
	const value = parseSelection(raw);
	return isWorkflowProjectSpec(value) ? value : undefined;
}

export function launchRoles(
	schema: WorkflowSchema,
	_actions: WorkflowAction[],
	_target: string,
	values: Record<string, string>,
	executors: ExecutorsStore,
	catalog: ModelCatalogStore,
) {
	return Object.keys(schema)
		.filter((name) => schema[name] === 'model')
		.map((name) => {
			const value = modelValue(values[name]);
			if (!value || !executors.isReady(value.executorId)) return { name, valid: false };
			const models = catalog.forExecutor(value.executorId);
			return { name, valid: roleModelAvailable(models, models.getSelectableAgents(), value) };
		});
}
