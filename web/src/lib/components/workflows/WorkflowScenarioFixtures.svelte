<script lang="ts">
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import { fixtureKey } from '$lib/workflows/simulation/workflow-scenario.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import {
		actionFor,
		fixtureLabel,
		observationAccepts,
		observationSummary,
	} from './workflow-simulation-labels.js';
	import WorkflowFixtureForm from './WorkflowFixtureForm.svelte';

	let {
		session,
		traceId,
	}: {
		session: WorkflowDraftSession;
		traceId: string;
	} = $props();
	const responsesId = $props.id();
	const scenario = $derived(session.scenario);
	const program = $derived(session.validation.result?.response.program ?? null);
	let editingKey = $state<string | null>(null);
</script>

<section class="flex flex-col gap-2" aria-labelledby={responsesId} data-workflow-scenario-responses>
	<h3 id={responsesId} class="text-[13px] font-semibold">{m.workflow_simulation_responses()}</h3>
	{#if scenario.fixtures.length === 0}
		<p class="border-b border-border pb-2 text-muted-foreground">
			{m.workflow_scenario_no_responses()}
		</p>
	{:else}
		<ul class="flex flex-col">
			{#each scenario.fixtures as fixture (fixtureKey(fixture))}
				{@const key = fixtureKey(fixture)}
				{@const action = actionFor(program, fixture.actionId)}
				<li
					class="flex min-h-[42px] flex-wrap items-center gap-x-3 gap-y-2 border-b border-border py-2 text-[13px]"
					data-workflow-fixture={key}
				>
					{#if editingKey === key}
						<div class="basis-full">
							<WorkflowFixtureForm
								formId={`${traceId}-fixture-${key}`}
								accepts={observationAccepts(fixture, program)}
								choices={action?.choices ?? []}
								signals={action?.signals}
								initial={fixture.observation}
								submitLabel={m.workflow_fixture_save()}
								onsubmit={(observation) => {
									scenario.replaceObservationFor(key, observation);
									editingKey = null;
								}}
								oncancel={() => (editingKey = null)}
							/>
						</div>
					{:else}
						<span class="min-w-0 flex-1 basis-40 truncate">
							<span class="font-medium">{fixtureLabel(fixture)}</span>
							<span class="text-muted-foreground">: {observationSummary(fixture)}</span>
						</span>
						<div class="ms-auto flex items-center gap-1">
							<button
								type="button"
								class="workflow-button"
								onclick={() => (editingKey = key)}
								data-workflow-fixture-edit
							>
								{m.workflow_fixture_edit()}
							</button>
							<button
								type="button"
								class="workflow-button"
								onclick={() => {
									if (editingKey === key) editingKey = null;
									scenario.removeFixtureFor(key);
								}}
								data-workflow-fixture-remove
							>
								{m.workflow_fixture_remove()}
							</button>
						</div>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</section>
