<script lang="ts">
	import Play from '@lucide/svelte/icons/play';
	import Square from '@lucide/svelte/icons/square';
	import type { WorkflowFixture, WorkflowSourceRef } from '$shared/workflow-types';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import {
		WORKFLOW_SCENARIO_PRESETS,
		type WorkflowPresetId,
	} from '$lib/workflows/simulation/workflow-presets.js';
	import {
		fixtureKey,
		observationKind,
	} from '$lib/workflows/simulation/workflow-scenario.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowFixtureForm from './WorkflowFixtureForm.svelte';
	import WorkflowProblems from './WorkflowProblems.svelte';
	import WorkflowTrace from './WorkflowTrace.svelte';
	import {
		operationBranchLabel,
		operationLabel,
		simulationActivityLabel,
		simulationStatusLabel,
	} from './workflow-labels.js';

	let {
		session,
		visible,
		traceId,
		onShowSource,
	}: {
		session: WorkflowDraftSession;
		visible: boolean;
		traceId: string;
		onShowSource: (ref: WorkflowSourceRef) => void;
	} = $props();

	const simulation = $derived(session.simulation);
	const scenario = $derived(session.scenario);
	const program = $derived(session.validation.result?.response.program ?? null);
	const response = $derived(simulation.result?.response ?? null);
	const running = $derived(simulation.activity === 'running');
	const inputNames = $derived(program ? Object.keys(program.inputs) : Object.keys(scenario.inputs));
	const activityLabel = $derived(simulationActivityLabel(simulation.activity));
	const comparison = $derived(simulation.comparison);
	let editingKey = $state<string | null>(null);
	let scenarioOpen = $state(true);

	const presetLabels: Record<WorkflowPresetId, () => string> = {
		'approve-immediately': m.workflow_preset_approve,
		'request-changes-twice': m.workflow_preset_changes_twice,
	};

	function fixtureLabel(fixture: WorkflowFixture): string {
		return `${operationLabel(fixture)} · ${operationBranchLabel(fixture.branchPath)}`;
	}

	function observationSummary(fixture: WorkflowFixture): string {
		if ('agentStarted' in fixture.observation) return m.workflow_observation_agent_started();
		if ('timerFired' in fixture.observation) return m.workflow_fixture_timer_summary({ deadline: fixture.observation.timerFired.dueAtMs });
		if ('workspace' in fixture.observation) return m.workflow_kind_workspace();
		const observation = fixture.observation as Record<string, Record<string, unknown>>;
		const kind = observationKind(fixture.observation);
		const body = observation[kind];
		switch (kind) {
			case 'agent':
				return String(body.text ?? '');
			case 'decision':
				return String(body.choice ?? '');
			case 'shell':
				return m.workflow_fixture_exit_summary({ code: String(body.exitCode ?? '') });
			case 'signal':
				return `${String(body.signalId ?? '')} ${String(body.key ?? '')}`;
			case 'close':
				return String(body.signalId ?? '');
			default:
				return String(body.message ?? '');
		}
	}

	function choicesFor(actionId: string) {
		return program?.actions.find((action) => action.id === actionId)?.choices ?? [];
	}

	function signalsFor(actionId: string) {
		return program?.actions.find((action) => action.id === actionId)?.signals ?? {};
	}

	function acceptsFor(fixture: WorkflowFixture) {
		const action = program?.actions.find((entry) => entry.id === fixture.actionId);
		const kind = observationKind(fixture.observation);
		if (kind === 'agent-started') return [kind] as const;
		if (!action) return [kind] as const;
		if (action.kind === 'user_decision') return ['decision', 'failure', 'unknown', 'stopped'] as const;
		if (action.kind === 'shell') return ['shell', 'failure', 'unknown', 'stopped'] as const;
		return ['agent', 'signal', 'close', 'failure', 'unknown', 'stopped'] as const;
	}

	function selectPreset(value: string): void {
		const preset = WORKFLOW_SCENARIO_PRESETS.find((entry) => entry.id === value);
		if (preset) scenario.applyPreset(preset.id);
	}
</script>

<section class="@container flex h-full min-h-0 flex-col" aria-label={m.workflow_simulation_title()} data-workflow-simulation>
	<div class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-2">
		<span class="workflow-badge workflow-badge-simulation">{m.workflow_origin_simulation()}</span>
		<button
			type="button"
			class="workflow-button workflow-button-primary"
			disabled={!session.canSimulate}
			onclick={() => session.simulate()}
			data-workflow-simulate
		>
			<Play class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_simulate()}
		</button>
		{#if running}
			<button type="button" class="workflow-button" onclick={() => simulation.cancel()}>
				<Square class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_cancel()}
			</button>
		{/if}
		<span class="min-w-0 flex-1 truncate text-xs" role="status" data-workflow-simulation-status>
			{#if activityLabel}
				{activityLabel}
			{:else if response}
				{simulationStatusLabel(response.status)}
			{:else}
				{m.workflow_sim_not_run()}
			{/if}
			{#if simulation.stale && response}
				<span class="ml-1 workflow-badge">{m.workflow_sim_stale()}</span>
			{/if}
		</span>
	</div>
	{#if comparison}
		<div class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-2 text-xs"
			data-workflow-trace-comparison>
			<strong>{m.workflow_compare_previous()}</strong>
			{#if comparison.kind === 'operation'}
				{#if comparison.before && comparison.after}
					<span>{m.workflow_compare_changed({ operation: operationLabel(comparison.after) })}</span>
				{:else if comparison.after}
					<span>{m.workflow_compare_added({ operation: operationLabel(comparison.after) })}</span>
				{:else if comparison.before}
					<span>{m.workflow_compare_removed({ operation: operationLabel(comparison.before) })}</span>
				{/if}
				{#if comparison.after}
					{@const id = comparison.after.id}
					<button type="button" class="workflow-button" onclick={() => session.traceView.select(id)}>{m.workflow_compare_inspect()}</button>
				{/if}
				<details class="w-full min-w-0">
					<summary class="cursor-pointer">{m.workflow_compare_arguments()}</summary>
					<div class="mt-2 grid grid-cols-1 gap-2 @3xl:grid-cols-2" data-workflow-trace-diff>
					{#each [{ label: m.workflow_compare_before(), operation: comparison.before }, { label: m.workflow_compare_after(), operation: comparison.after }] as { label, operation } (label)}
							<div class="min-w-0 border border-border p-2">
								<h4 class="font-semibold">{label}</h4>
								{#if operation}
									<pre class="max-h-28 overflow-auto whitespace-pre-wrap break-words font-mono">{JSON.stringify({ data: operation.data, result: operation.result }, null, 2)}</pre>
								{:else}
									<span class="text-muted-foreground">{m.workflow_compare_not_present()}</span>
								{/if}
							</div>
						{/each}
					</div>
				</details>
			{:else if comparison.kind === 'outcome'}
				<span>{m.workflow_compare_outcome()}</span>
			{:else if comparison.kind === 'partial'}
				<span>{m.workflow_compare_partial()}</span>
			{:else}
				<span>{m.workflow_compare_same()}</span>
			{/if}
		</div>
	{/if}
	{#if session.manifest && (!session.manifest.bundle || session.manifest.stale || session.manifest.capturing)}
		{@const manifest = session.manifest}
		<div
			role="status"
			class="flex shrink-0 flex-wrap items-center gap-2 border-b border-status-warning-border bg-status-warning px-3 py-1.5 text-xs text-status-warning-foreground"
			data-workflow-capture-required
		>
			<span class="min-w-0 flex-1">
				{manifest.capturing
					? m.workflow_capture_running()
					: manifest.bundle
						? m.workflow_capture_stale_simulation()
						: m.workflow_capture_required()}
			</span>
			<button
				type="button"
				class="workflow-button"
				disabled={manifest.capturing}
				onclick={() => void manifest.capture()}>{m.workflow_capture_again()}</button
			>
		</div>
	{/if}
	{#if simulation.problem}
		<p role="alert" class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive">
			{#if simulation.problem.kind === 'input'}
				{m.workflow_sim_invalid_input({ field: simulation.problem.field })}
			{:else}
				{simulation.problem.message}
			{/if}
		</p>
	{/if}
	<div class="max-h-[45%] min-h-0 shrink-0 overflow-auto border-b border-border">
		<details class="px-3 py-2" bind:open={scenarioOpen}>
			<summary class="cursor-pointer text-xs font-semibold">{m.workflow_scenario_title()}</summary>
			<div class="mt-2 space-y-3 text-xs">
				<label class="flex items-center gap-2">
					<span class="text-muted-foreground">{m.workflow_scenario_preset()}</span>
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
					<fieldset class="space-y-1">
						<legend class="font-medium">{m.workflow_scenario_inputs()}</legend>
						{#each inputNames as name (name)}
							<label class="flex items-center gap-2">
								<span class="w-28 shrink-0 truncate text-muted-foreground">{name}</span>
								<input
									class="workflow-input min-w-0 flex-1"
									value={scenario.inputs[name] ?? ''}
									oninput={(event) => scenario.setInput(name, event.currentTarget.value)}
								/>
							</label>
						{/each}
					</fieldset>
				{/if}
				<div>
					<h4 class="font-medium">{m.workflow_scenario_responses()}</h4>
					{#if scenario.fixtures.length === 0}
						<p class="text-muted-foreground">{m.workflow_scenario_no_responses()}</p>
					{:else}
						<ol class="mt-1 space-y-1">
							{#each scenario.fixtures as fixture (fixtureKey(fixture))}
								{@const key = fixtureKey(fixture)}
								<li class="rounded border border-border p-1.5">
									{#if editingKey === key}
										<WorkflowFixtureForm
											formId={`${traceId}-fixture-${key}`}
											accepts={acceptsFor(fixture)}
											choices={choicesFor(fixture.actionId)}
											signals={signalsFor(fixture.actionId)}
											initial={fixture.observation}
											submitLabel={m.workflow_fixture_save()}
											onsubmit={(observation) => {
												scenario.replaceObservationFor(key, observation);
												editingKey = null;
											}}
											oncancel={() => (editingKey = null)}
										/>
									{:else}
										<div class="flex items-center gap-2">
											<span class="min-w-0 flex-1 truncate">
												<span class="font-medium">{fixtureLabel(fixture)}</span>
												<span class="text-muted-foreground">: {observationSummary(fixture)}</span>
											</span>
											<button type="button" class="workflow-button" onclick={() => (editingKey = key)}
												>{m.workflow_fixture_edit()}</button
											>
											<button
												type="button"
												class="workflow-button"
												onclick={() => {
													if (editingKey === key) editingKey = null;
													scenario.removeFixtureFor(key);
												}}>{m.workflow_fixture_remove()}</button
											>
										</div>
									{/if}
								</li>
							{/each}
						</ol>
					{/if}
				</div>
			</div>
		</details>
		{#if response && response.pending.length > 0}
			<div class="space-y-2 border-t border-border px-3 py-2 text-xs" data-workflow-pending>
				<h4 class="font-semibold">{m.workflow_pending_title()}</h4>
				{#if simulation.scenarioStale}
					<p role="status" class="text-muted-foreground">{m.workflow_pending_scenario_changed()}</p>
				{/if}
				{#each response.pending as pending (pending.operationId)}
					{@const data = simulation.model.byId.get(pending.operationId)?.operation.data}
					{@const deadline = data?.dueAtMs}
					<div class="rounded border border-border p-2">
						<p class="mb-1">
							{m.workflow_pending_needs({
								operation: operationLabel(pending),
								branch: operationBranchLabel(pending.branchPath),
							})}
						</p>
						<WorkflowFixtureForm
							formId={`${traceId}-pending-${pending.operationId}`}
							accepts={pending.accepts}
							choices={pending.choices}
							signals={signalsFor(pending.actionId)}
							timerDeadline={pending.kind === 'timer' && typeof deadline === 'number' ? deadline : undefined}
							workspaceIntent={pending.kind === 'workspace' ? data : undefined}
							submitLabel={m.workflow_pending_continue()}
							disabled={running || simulation.scenarioStale}
							onsubmit={(observation) => {
								if (running || simulation.scenarioStale) return;
								scenario.appendFixture({
									branchPath: pending.branchPath,
									actionId: pending.actionId,
									occurrence: pending.occurrence,
									observation,
								});
								session.simulate({ pinned: true });
							}}
						/>
					</div>
				{/each}
			</div>
		{/if}
		{#if response && response.unusedFixtures.length > 0}
			<div class="border-t border-border px-3 py-2 text-xs" role="status">
				<h4 class="font-semibold">{m.workflow_unused_title()}</h4>
				<ul>
					{#each response.unusedFixtures as unused (unused.index)}
						{@const fixture = simulation.result?.request.scenario[unused.index]}
						<li>{fixture ? fixtureLabel(fixture) : unused.index + 1}: {unused.reason}</li>
					{/each}
				</ul>
			</div>
		{/if}
		{#if response && response.diagnostics.length > 0}
			<div class="border-t border-border">
				<WorkflowProblems diagnostics={response.diagnostics} stale={false} onNavigate={onShowSource} />
			</div>
		{/if}
		{#if response?.truncated}
			<p class="border-t border-border px-3 py-1.5 text-xs text-muted-foreground" role="status">
				{m.workflow_sim_truncated()}
			</p>
		{/if}
		{#if response && response.status === 'completed' && response.result !== undefined}
			<div class="border-t border-border px-3 py-2 text-xs">
				<h4 class="font-semibold">{m.workflow_sim_result()}</h4>
				<pre class="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 font-mono">{JSON.stringify(response.result, null, 2)}</pre>
			</div>
		{/if}
	</div>
	<div class="min-h-0 flex-1">
		<WorkflowTrace
			model={simulation.model}
			viewState={session.traceView}
			{visible}
			{traceId}
			{onShowSource}
		/>
	</div>
</section>
