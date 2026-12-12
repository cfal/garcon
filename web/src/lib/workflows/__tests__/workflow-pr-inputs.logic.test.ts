import { describe, expect, it } from 'vitest';
import { workflowPullRequestInputs } from '../triggers/workflow-pr-inputs.js';

describe('pull request trigger workflow inputs', () => {
	it('excludes mapped values from fixed inputs and ignores mappings for fields outside the revision', () => {
		expect(workflowPullRequestInputs(
			{ head: 'text', number: 'number', include: 'boolean' },
			{ head: 'former head', number: '1', include: 'true' },
			{ head: 'observedHead', number: 'number', removed: 'repository' },
		)).toEqual({
			ok: true,
			value: { fixedInputs: { include: true }, eventInputs: { head: 'observedHead', number: 'number' } },
		});
	});

	it('rejects mappings that conflict with the published field type', () => {
		expect(workflowPullRequestInputs({ head: 'number' }, { head: '1' }, { head: 'observedHead' }))
			.toEqual({ ok: false, field: 'head' });
		expect(workflowPullRequestInputs({ number: 'json' }, {}, { number: 'number' })).toMatchObject({ ok: true });
	});
});
