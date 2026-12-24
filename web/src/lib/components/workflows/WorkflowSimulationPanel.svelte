<script lang="ts">
	import { SvelteFlowProvider } from '@xyflow/svelte';
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { simulationActivityLabel, simulationStatusLabel } from './workflow-labels.js';
	import { retainedLayoutWidth } from './workflow-layout-width.js';
	import WorkflowPaneResizer from './WorkflowPaneResizer.svelte';
	import WorkflowScenarioPanel from './WorkflowScenarioPanel.svelte';
	import { workflowSplitBounds } from './workflow-split-ratio.js';
	import WorkflowSimulationResult from './WorkflowSimulationResult.svelte';
	import WorkflowTraceGraph from './WorkflowTraceGraph.svelte';
	import WorkflowTraceList from './WorkflowTraceList.svelte';
	import './workflows.css';

	const SPLIT_MIN_PX = 640;

	let {
		session,
		visible,
		traceId,
		forceStacked = false,
		onShowSource,
	}: {
		session: WorkflowDraftSession;
		visible: boolean;
		traceId: string;
		forceStacked?: boolean;
		onShowSource: (ref: WorkflowSourceRef) => void;
	} = $props();
	const graphId = $props.id();
	const simulation = $derived(session.simulation);
	const model = $derived(simulation.model);
	const response = $derived(simulation.result?.response ?? null);
	const activityLabel = $derived(simulationActivityLabel(simulation.activity));
	const graphAvailable = $derived(!model.exceedsGraphBudget);
	const showGraph = $derived(visible && model.nodes.length > 0 && graphAvailable);
	const showList = $derived(visible && model.nodes.length > 0 && !graphAvailable);
	let element = $state<HTMLElement | null>(null);
	let width = $state(0);
	const split = $derived(!forceStacked && width >= SPLIT_MIN_PX);
	const bounds = $derived(workflowSplitBounds(width));
</script>

<section
	bind:this={element}
	class="flex h-full min-h-0 bg-background"
	class:flex-col={!split}
	aria-label={m.workflow_simulation_title()}
	data-workflow-simulation
	data-workflow-simulation-layout={split ? 'split' : 'stacked'}
	{@attach retainedLayoutWidth((next) => (width = next))}
>
	<div
		id={graphId}
		class="simulation-board relative min-h-0 min-w-0 overflow-hidden"
		class:simulation-board-stacked={!split}
		class:simulation-board-empty={model.nodes.length === 0}
		class:simulation-board-awaiting={(response?.pending.length ?? 0) > 0}
		style:flex={split ? `0 1 ${session.sourceRatio * 100}%` : undefined}
		data-workflow-simulation-graph
	>
		{#if showGraph}
			<SvelteFlowProvider>
				<WorkflowTraceGraph {model} viewState={session.traceView} flowId={`${traceId}-graph`} />
			</SvelteFlowProvider>
		{:else if showList}
			<div class="flex h-full min-h-0 flex-col">
				<p role="status" class="shrink-0 px-3 py-1.5 text-xs text-muted-foreground">
					{m.workflow_trace_graph_budget({ count: model.nodes.length })}
				</p>
				<div class="min-h-0 flex-1">
					<WorkflowTraceList {model} viewState={session.traceView} listId={`${traceId}-list`} />
				</div>
			</div>
		{:else if visible && model.nodes.length === 0}
			<p
				role="status"
				class="absolute inset-0 grid place-items-center px-4 text-center text-xs text-muted-foreground"
				data-workflow-simulation-empty
			>
				{m.workflow_sim_not_run()}
			</p>
		{/if}
	</div>
	{#if split}
		<WorkflowPaneResizer
			value={session.sourceRatio}
			{bounds}
			label={m.workflow_resize_simulation()}
			controls={graphId}
			container={element}
			onresize={(ratio) => session.setSourceRatio(ratio)}
		/>
	{/if}
	<div
		class="min-h-0 min-w-0 flex-1 overflow-auto border-border"
		class:border-t={!split}
		data-workflow-simulation-controls
	>
		{#if session.manifest && (!session.manifest.bundle || session.manifest.stale || session.manifest.capturing)}
			{@const manifest = session.manifest}
			<div
				role="status"
				class="flex shrink-0 flex-wrap items-center gap-2 border-b border-status-warning-border bg-status-warning px-4 py-1.5 text-xs text-status-warning-foreground"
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
			<p
				role="alert"
				class="shrink-0 border-b border-border px-4 py-1.5 text-xs text-destructive"
				data-workflow-simulation-problem
			>
				{#if simulation.problem.kind === 'input'}
					{m.workflow_sim_invalid_input({ field: simulation.problem.field })}
				{:else}
					{simulation.problem.message}
				{/if}
			</p>
		{/if}
		<p role="status" class="sr-only" data-workflow-simulation-status>
			{activityLabel ??
				(response ? simulationStatusLabel(response.status) : m.workflow_sim_not_run())}
		</p>
		<WorkflowScenarioPanel {session} {traceId} />
		<WorkflowSimulationResult {session} {traceId} {onShowSource} />
	</div>
</section>

<style>
	.simulation-board-empty {
		background-image: radial-gradient(hsl(var(--muted-foreground) / 0.21) 0.8px, transparent 0.8px);
		background-size: 21px 21px;
	}
	.simulation-board-stacked {
		flex: 0 0 auto;
		height: clamp(12.5rem, 30dvh, 20rem);
	}
	.simulation-board-stacked.simulation-board-awaiting {
		height: clamp(7.5rem, 100% - 10.5rem, 13.5rem);
	}
	.simulation-board-stacked.simulation-board-empty {
		height: 7.5rem;
	}
</style>
