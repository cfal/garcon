import { describe, expect, it } from 'vitest';
import type { JsonValue } from '$shared/json';
import {
	WORKFLOW_DATA_MAX_DEPTH,
	convertFields,
	isWorkflowData,
} from '../fields/workflow-field-values.js';

function nested(levels: number): JsonValue {
	let value: JsonValue = 1;
	for (let level = 0; level < levels; level += 1) value = [value];
	return value;
}

describe('workflow field values', () => {
	it('submits model roles as validated JSON objects', () => {
		const reviewer = {
			kind: 'model', executorId: 'local', agentId: 'agent', model: 'example', apiProviderId: 'provider',
			modelEndpointId: 'endpoint', thinkingMode: 'high',
		};
		const convert = (raw: string) => convertFields({ reviewer: 'model' }, { reviewer: raw });
		expect(convert(JSON.stringify(reviewer))).toEqual({ ok: true, value: { reviewer } });
		for (const raw of [
			'', '{', 'null', '[]', '"model"', '{}',
			...[
				{ agentId: ' ' }, { model: null }, { thinkingMode: 'unknown' },
				{ apiProviderId: undefined }, { modelEndpointId: undefined },
				{ permissionMode: 'default' }, { executorId: '' },
			].map((patch) => JSON.stringify({ ...reviewer, ...patch })),
		]) {
			expect(convert(raw)).toEqual({ ok: false, field: 'reviewer' });
		}
	});

	it('requires executor-qualified projects for existing and future folders', () => {
		const project = { kind: 'project', executorId: 'worker', projectPath: '/checkout' };
		for (const field of ['project', { type: 'project', allowNew: true }] as const) {
			const convert = (value: unknown) => convertFields({ folder: field }, { folder: JSON.stringify(value) });
			expect(convert(project)).toEqual({ ok: true, value: { folder: project } });
			expect(convert({ ...project, executorId: '' })).toEqual({ ok: false, field: 'folder' });
		}
	});

	it('converts each declared field by its type', () => {
		expect(
			convertFields(
				{ title: 'text', count: 'number', ready: 'boolean', payload: 'json' },
				{ title: 'Synthetic', count: ' 3 ', ready: 'true', payload: '{"items":[1,"two",false]}' },
			),
		).toEqual({
			ok: true,
			value: { title: 'Synthetic', count: 3, ready: true, payload: { items: [1, 'two', false] } },
		});
		expect(convertFields(null, { note: 'kept as text' })).toEqual({ ok: true, value: { note: 'kept as text' } });
	});

	it('names the field that does not match its type', () => {
		expect(convertFields({ count: 'number' }, { count: 'Infinity' })).toEqual({ ok: false, field: 'count' });
		expect(convertFields({ count: 'number' }, {})).toEqual({ ok: false, field: 'count' });
		expect(convertFields({ ready: 'boolean' }, { ready: 'yes' })).toEqual({ ok: false, field: 'ready' });
		expect(convertFields({ payload: 'json' }, { payload: '{' })).toEqual({ ok: false, field: 'payload' });
	});

	it('rejects null as the entire value of a required JSON field', () => {
		expect(isWorkflowData(null)).toBe(false);
		for (const payload of ['null', '  null\n']) {
			expect(convertFields({ payload: 'json' }, { payload })).toEqual({ ok: false, field: 'payload' });
		}
	});

	it('preserves nested nulls and the JSON string "null"', () => {
		for (const raw of ['"null"', '{"a":null}', '[1,[null]]', '{"a":{"b":[{"c":null}]}}']) {
			expect(convertFields({ payload: 'json' }, { payload: raw })).toEqual({ ok: true, value: { payload: JSON.parse(raw) } });
		}
	});

	it('rejects JSON numbers that overflow, which would reach the server as null', () => {
		for (const raw of ['1e999', '{"a":-1e999}', '[1,[1e999]]']) {
			expect(convertFields({ payload: 'json' }, { payload: raw })).toEqual({ ok: false, field: 'payload' });
		}
		expect(convertFields({ payload: 'json' }, { payload: '{"a":1e308}' })).toEqual({
			ok: true,
			value: { payload: { a: 1e308 } },
		});
	});

	it('accepts the server nesting limit and rejects one level more', () => {
		expect(isWorkflowData(nested(WORKFLOW_DATA_MAX_DEPTH))).toBe(true);
		expect(isWorkflowData(nested(WORKFLOW_DATA_MAX_DEPTH + 1))).toBe(false);
		expect(
			convertFields({ payload: 'json' }, { payload: JSON.stringify(nested(WORKFLOW_DATA_MAX_DEPTH + 1)) }),
		).toEqual({ ok: false, field: 'payload' });
	});
});
