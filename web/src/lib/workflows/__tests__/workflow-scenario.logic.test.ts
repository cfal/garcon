import { describe, expect, it } from 'vitest';
import { WorkflowScenarioState, fixtureKey } from '../simulation/workflow-scenario.svelte.js';
import { workflowPreset } from '../simulation/workflow-presets.js';

describe('workflow scenario fixtures', () => {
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
