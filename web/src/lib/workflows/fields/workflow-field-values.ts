import type { JsonObject, JsonValue } from '$shared/json';
import type { WorkflowSchema } from '$shared/workflow-types';

export const WORKFLOW_DATA_MAX_DEPTH = 32;

type WorkflowFieldValue = { readonly ok: true; readonly value: JsonValue } | { readonly ok: false };

export type WorkflowFieldsResult =
	| { readonly ok: true; readonly value: JsonObject }
	| { readonly ok: false; readonly field: string };

export function isWorkflowData(value: JsonValue, depth = 0): boolean {
	if (value === null) return false;
	if (typeof value === 'number') return Number.isFinite(value);
	if (typeof value !== 'object') return true;
	if (depth >= WORKFLOW_DATA_MAX_DEPTH) return false;
	const items = Array.isArray(value) ? value : Object.values(value);
	return items.every((item) => isWorkflowData(item, depth + 1));
}

function convertFieldValue(type: WorkflowSchema[string] | undefined, raw: string): WorkflowFieldValue {
	switch (type) {
		case 'number': {
			const value = Number(raw.trim());
			return raw.trim() !== '' && Number.isFinite(value) ? { ok: true, value } : { ok: false };
		}
		case 'boolean':
			return raw === 'true' || raw === 'false' ? { ok: true, value: raw === 'true' } : { ok: false };
		case 'json': {
			let value: JsonValue;
			try {
				value = JSON.parse(raw) as JsonValue;
			} catch {
				return { ok: false };
			}
			return isWorkflowData(value) ? { ok: true, value } : { ok: false };
		}
		default:
			return { ok: true, value: raw };
	}
}

export function convertFields(
	schema: WorkflowSchema | null,
	raw: Readonly<Record<string, string>>,
): WorkflowFieldsResult {
	const value: Record<string, JsonValue> = {};
	for (const name of schema ? Object.keys(schema) : Object.keys(raw)) {
		const converted = convertFieldValue(schema?.[name], raw[name] ?? '');
		if (!converted.ok) return { ok: false, field: name };
		value[name] = converted.value;
	}
	return { ok: true, value };
}
