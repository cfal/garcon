<script lang="ts">
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { operationLabel } from './workflow-labels.js';
	import {
		fixtureLabel,
		operationSummary,
		simulationSummaryText,
		simulationTone,
	} from './workflow-simulation-labels.js';
	import WorkflowProblems from './WorkflowProblems.svelte';
	import WorkflowTraceInspector from './WorkflowTraceInspector.svelte';
	import WorkflowTraceList from './WorkflowTraceList.svelte';

	let {
		session,
		traceId,
		onShowSource,
	}: {
		session: WorkflowDraftSession;
		traceId: string;
		onShowSource: (ref: WorkflowSourceRef) => void;
	} = $props();
	const simulation = $derived(session.simulation);
	const response = $derived(simulation.result?.response ?? null);
	const model = $derived(simulation.model);
	const comparison = $derived(simulation.comparison);
	const node = $derived.by(() => {
		const selectedId = session.traceView.selectedId;
		const selected = selectedId ? (model.byId.get(selectedId) ?? null) : null;
		return selected ?? model.nodes.at(-1) ?? null;
	});
	const summary = $derived(node ? operationSummary(node) : null);
</script>

{#if response}
	<div class="flex flex-col" data-workflow-simulation-result>
		{#if comparison}
			<div
				class="flex shrink-0 flex-col gap-2 border-t border-border px-4 py-2 text-xs"
				data-workflow-trace-comparison
			>
				<span class="font-semibold">{m.workflow_compare_previous()}</span>
				{#if comparison.kind === 'operation'}
					<div class="flex flex-wrap items-center gap-2">
						{#if comparison.before && comparison.after}
							<span
								>{m.workflow_compare_changed({ operation: operationLabel(comparison.after) })}</span
							>
						{:else if comparison.after}
							<span
								>{m.workflow_compare_added({ operation: operationLabel(comparison.after) })}</span
							>
						{:else if comparison.before}
							<span
								>{m.workflow_compare_removed({
									operation: operationLabel(comparison.before),
								})}</span
							>
						{/if}
						{#if comparison.after}
							{@const id = comparison.after.id}
							<button
								type="button"
								class="workflow-button"
								onclick={() => session.traceView.select(id)}
							>
								{m.workflow_compare_inspect()}
							</button>
						{/if}
					</div>
					<details>
						<summary class="cursor-pointer">{m.workflow_compare_arguments()}</summary>
						<div class="mt-2 grid grid-cols-1 gap-2 @3xl:grid-cols-2" data-workflow-trace-diff>
							{#each [{ label: m.workflow_compare_before(), operation: comparison.before }, { label: m.workflow_compare_after(), operation: comparison.after }] as { label, operation } (label)}
								<div class="min-w-0 border border-border p-2">
									<h4 class="font-semibold">{label}</h4>
									{#if operation}
										<pre
											class="max-h-28 overflow-auto whitespace-pre-wrap break-words font-mono">{JSON.stringify(
												{ data: operation.data, result: operation.result },
												null,
												2,
											)}</pre>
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
		{#if response.unusedFixtures.length > 0}
			<div class="border-t border-border px-4 py-2 text-xs" role="status" data-workflow-unused>
				<h3 class="font-semibold">{m.workflow_unused_title()}</h3>
				<ul>
					{#each response.unusedFixtures as unused (unused.index)}
						{@const fixture = simulation.result?.request.scenario[unused.index]}
						<li>{fixture ? fixtureLabel(fixture) : unused.index + 1}: {unused.reason}</li>
					{/each}
				</ul>
			</div>
		{/if}
		{#if response.diagnostics.length > 0}
			<div class="border-t border-border">
				<WorkflowProblems
					diagnostics={response.diagnostics}
					stale={false}
					onNavigate={onShowSource}
				/>
			</div>
		{/if}
		{#if response.truncated}
			<p class="border-t border-border px-4 py-1.5 text-xs text-muted-foreground" role="status">
				{m.workflow_sim_truncated()}
			</p>
		{/if}
		<section
			class="flex flex-col gap-1.5 border-t border-border px-4 py-4 text-[13px]"
			aria-label={m.workflow_sim_result()}
			data-workflow-simulation-summary
		>
			<p class="flex flex-wrap items-center gap-2 text-muted-foreground">
				<span
					class="workflow-status-shape"
					data-tone={simulationTone(response.status)}
					aria-hidden="true"
				></span>
				<span data-workflow-simulation-status-text>
					{simulationSummaryText(response.status, model.nodes.length)}
				</span>
				{#if simulation.stale}<span class="workflow-badge">{m.workflow_sim_stale()}</span>{/if}
			</p>
			{#if node}
				<h3 class="mt-1.5 font-semibold" data-workflow-simulation-operation={node.id}>
					{operationLabel(node)}
				</h3>
				<p class="break-words text-sm" data-workflow-simulation-summary-text>
					{summary ?? m.workflow_inspector_no_result()}
				</p>
				<details class="mt-2">
					<summary class="cursor-pointer font-medium">{m.workflow_editor_details()}</summary>
					<div class="mt-2 border border-border">
						<WorkflowTraceInspector {model} viewState={session.traceView} {onShowSource} />
					</div>
				</details>
			{/if}
			{#if response.status === 'completed' && response.result !== undefined}
				<details>
					<summary class="cursor-pointer font-medium">{m.workflow_sim_result()}</summary>
					<pre
						class="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 font-mono">{JSON.stringify(
							response.result,
							null,
							2,
						)}</pre>
				</details>
			{/if}
			{#if model.nodes.length > 1}
				<details>
					<summary class="cursor-pointer font-medium">{m.workflow_editor_steps_all()}</summary>
					<div class="mt-1 max-h-64 overflow-auto border border-border">
						<WorkflowTraceList {model} viewState={session.traceView} listId={`${traceId}-steps`} />
					</div>
				</details>
			{/if}
		</section>
	</div>
{/if}
