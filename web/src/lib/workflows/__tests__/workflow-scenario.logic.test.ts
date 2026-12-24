import { describe, expect, it } from 'vitest';
import { WorkflowScenarioState, fixtureKey } from '../simulation/workflow-scenario.svelte.js';
import { pythonLanguage } from '@codemirror/lang-python';
import { WORKFLOW_REVIEW_STARTER, workflowPreset } from '../simulation/workflow-presets.js';

describe('workflow scenario fixtures', () => {
	it('parses the generated starter as Python and preserves the escaped prompt newline', () => {
		const errors: number[] = [];
		pythonLanguage.parser.parse(WORKFLOW_REVIEW_STARTER).iterate({
			enter(node) {
				if (node.type.isError) errors.push(node.from);
			},
		});
		expect(errors).toEqual([]);
		expect(WORKFLOW_REVIEW_STARTER).toContain('"Approve the note or request edits.\\n" + draft["text"]');
	});

	it('edits fixtures by identity so removing an earlier fixture cannot retarget an edit', () => {
		const preset = workflowPreset('request-changes-twice')!;
		const scenario = new WorkflowScenarioState({
			presetId: preset.id,
			inputs: preset.inputs,
			fixtures: preset.fixtures,
		});
		const target = fixtureKey(scenario.fixtures[2]);
		scenario.removeFixtureFor(fixtureKey(scenario.fixtures[0]));
		expect(scenario.replaceObservationFor(target, { agent: { text: 'Edited draft B' } })).toBe(true);
		const edited = scenario.fixtures.find((fixture) => fixtureKey(fixture) === target);
		expect(edited?.observation).toEqual({ agent: { text: 'Edited draft B' } });
		expect(scenario.fixtures[2].observation).toEqual(preset.fixtures[3].observation);
		scenario.removeFixtureFor(target);
		expect(scenario.replaceObservationFor(target, { agent: { text: 'Lost' } })).toBe(false);
		expect(scenario.presetId).toBeNull();
	});
});

it('uses role defaults or offline mocks until an explicit scenario edit', () => {
	const scenario = new WorkflowScenarioState(null);
	const program = { name: 'Review', inputs: { reviewer: 'model' as const }, actions: [] };
	const reviewer = { kind: 'model', executorId: 'local', apiProviderId: null, modelEndpointId: null, thinkingMode: null, agentId: 'example', model: 'review' };
	const defaults = { inputDefaults: { reviewer } };
	expect(scenario.inputsFor(program)).toEqual({ ok: true, value: { reviewer: { kind: 'model', executorId: 'local', apiProviderId: null, modelEndpointId: null, thinkingMode: null, agentId: 'mock', model: 'mock' } } });
	expect(scenario.inputsFor(program, defaults)).toEqual({ ok: true, value: { reviewer } });
	expect(scenario.snapshot().inputs).toEqual({});
	scenario.setInput('reviewer', JSON.stringify({ ...reviewer, model: 'custom' }));
	expect(scenario.inputsFor(program, defaults)).toEqual({ ok: true, value: { reviewer: { ...reviewer, model: 'custom' } } });
	scenario.setInput('reviewer', '');
	expect(scenario.inputsFor(program, defaults)).toEqual({ ok: false, field: 'reviewer' });
});
