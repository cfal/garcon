<script lang="ts">
	import Play from '@lucide/svelte/icons/play';
	import Square from '@lucide/svelte/icons/square';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import {
		WORKFLOW_SCENARIO_PRESETS,
		type WorkflowPresetId,
	} from '$lib/workflows/simulation/workflow-presets.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowScenarioFixtures from './WorkflowScenarioFixtures.svelte';
	import { simulationInputLabel } from './workflow-simulation-labels.js';
	import WorkflowSimulationPending from './WorkflowSimulationPending.svelte';

	let {
		session,
		traceId,
	}: {
		session: WorkflowDraftSession;
		traceId: string;
	} = $props();
	const simulation = $derived(session.simulation);
	const scenario = $derived(session.scenario);
	const inputNames = $derived.by(() => {
		const declared = session.validation.result?.response.program?.inputs;
		return Object.keys(declared ?? scenario.inputs);
	});
	const running = $derived(simulation.activity === 'running');
	const pending = $derived(simulation.result?.response.pending ?? []);
	const showResponseHistory = $derived(pending.length === 0 || scenario.fixtures.length > 0);
	const presetLabels: Record<WorkflowPresetId, () => string> = {
		'approve-immediately': m.workflow_preset_approve,
		'request-changes-twice': m.workflow_preset_changes_twice,
	};

	function selectPreset(value: string): void {
		const preset = WORKFLOW_SCENARIO_PRESETS.find((entry) => entry.id === value);
		if (preset) scenario.applyPreset(preset.id);
	}
</script>

<section
	class="flex shrink-0 flex-col gap-3 px-4 py-3 sm:gap-4 sm:py-[18px]"
	aria-label={m.workflow_scenario_title()}
	data-workflow-scenario
	data-workflow-scenario-awaiting={pending.length > 0}
>
	<div class="flex items-center justify-between gap-2">
		<h2 class="text-[15px] font-semibold">{m.workflow_scenario_title()}</h2>
		<div class="flex shrink-0 items-center gap-2">
			{#if running}
				<button
					type="button"
					class="workflow-button"
					onclick={() => simulation.cancel()}
					data-workflow-simulate-cancel
				>
					<Square class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_cancel()}
				</button>
			{/if}
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				disabled={!session.canSimulate}
				onclick={() => session.simulate()}
				data-workflow-simulate
			>
				<Play class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_simulate()}
			</button>
		</div>
	</div>
	{#if pending.length > 0}
		<WorkflowSimulationPending {session} {traceId} />
	{/if}
	<label class="grid gap-1.5 text-[13px]">
		<span>{m.workflow_scenario_response()}</span>
		<select
			class="workflow-input"
			value={scenario.presetId ?? ''}
			onchange={(event) => selectPreset(event.currentTarget.value)}
			data-workflow-preset
		>
			<option value="" disabled>{m.workflow_preset_custom()}</option>
			{#each WORKFLOW_SCENARIO_PRESETS as preset (preset.id)}
				<option value={preset.id}>{presetLabels[preset.id]()}</option>
			{/each}
		</select>
	</label>
	{#if inputNames.length > 0}
		<fieldset class="grid gap-3 text-[13px]">
			<legend class="sr-only">{m.workflow_scenario_inputs()}</legend>
			{#each inputNames as name (name)}
				<label class="grid gap-1.5">
					<span title={name}>{simulationInputLabel(name)}</span>
					<input
						class="workflow-input"
						value={scenario.inputs[name] ?? ''}
						oninput={(event) => scenario.setInput(name, event.currentTarget.value)}
						data-workflow-input={name}
					/>
				</label>
			{/each}
		</fieldset>
	{/if}
	{#if showResponseHistory}
		<WorkflowScenarioFixtures {session} {traceId} />
	{/if}
</section>
