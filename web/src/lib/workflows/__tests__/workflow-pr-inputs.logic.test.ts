import { describe, expect, it } from 'vitest';
import { suggestedPullRequestInputs, workflowPullRequestInputs } from '../triggers/workflow-pr-inputs.js';

describe('pull request trigger workflow inputs', () => {
	it('suggests the Auto-review event mapping only for a compatible schema', () => {
		const schema = { repository: 'text', number: 'number', observed_head: 'text' } as const;
		const mapping = suggestedPullRequestInputs(schema);
		expect(workflowPullRequestInputs(schema, {}, mapping)).toEqual({
			ok: true, value: { fixedInputs: {}, eventInputs: { repository: 'repository', number: 'number', observed_head: 'observedHead' } },
		});
		expect(suggestedPullRequestInputs({ ...schema, number: 'text' })).toEqual({});
	});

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
