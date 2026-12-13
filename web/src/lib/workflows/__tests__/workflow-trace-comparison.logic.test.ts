import { describe, expect, it } from 'vitest';
import { compareWorkflowTraces } from '../trace/workflow-trace-comparison.js';
import { simulateResponse } from './workflow-fixtures.js';

describe('workflow trace comparison', () => {
	it('ignores pinned identity and source offsets, but finds a changed synthetic result', () => {
		const before = simulateResponse();
		const previous = before.trace[0];
		const same = { ...previous, id: 'different-id', source: undefined };
		const equivalent = simulateResponse({ trace: [same, ...before.trace.slice(1).map((operation) => ({
			...operation,
			forkFrom: operation.forkFrom === previous.id ? same.id : operation.forkFrom,
			causes: operation.causes.map((cause) => 'operationId' in cause && cause.operationId === previous.id
				? { ...cause, operationId: same.id } : cause),
		}))] });
		expect(compareWorkflowTraces(before, equivalent)).toEqual({ kind: 'same' });
		const changed = { ...same, result: { text: 'A different answer' } };
		expect(compareWorkflowTraces(before, { ...equivalent, trace: [changed, ...equivalent.trace.slice(1)] }))
			.toEqual({ kind: 'operation', before: previous, after: changed });
	});

	it('distinguishes added work, changed final outcomes and truncated traces', () => {
		const response = simulateResponse();
		const empty = { ...response, trace: [] };
		expect(compareWorkflowTraces(empty, response)).toEqual({ kind: 'operation', before: undefined, after: response.trace[0] });
		expect(compareWorkflowTraces(empty, { ...empty, result: 'different' })).toEqual({ kind: 'outcome' });
		expect(compareWorkflowTraces({ ...empty, truncated: true }, empty)).toEqual({ kind: 'partial' });
	});
});
