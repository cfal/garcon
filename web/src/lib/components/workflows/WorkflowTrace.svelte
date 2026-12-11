<script lang="ts">
	import type { Snippet } from 'svelte';
	import { SvelteFlowProvider } from '@xyflow/svelte';
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import type {
		WorkflowTraceModel,
		WorkflowTraceNode,
	} from '$lib/workflows/trace/workflow-trace-model.js';
	import type { WorkflowTraceViewState } from '$lib/workflows/trace/workflow-trace-view-state.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowTraceGraph from './WorkflowTraceGraph.svelte';
	import WorkflowTraceInspector from './WorkflowTraceInspector.svelte';
	import WorkflowTraceList from './WorkflowTraceList.svelte';
	import { retainedLayoutWidth } from './workflow-layout-width.js';
	import './workflows.css';

	const WIDE_TRACE_PX = 640;

	let {
		model,
		viewState,
		visible,
		traceId,
		onShowSource,
		onOpenChat,
		actions,
	}: {
		model: WorkflowTraceModel;
		viewState: WorkflowTraceViewState;
		visible: boolean;
		traceId: string;
		onShowSource?: (ref: WorkflowSourceRef) => void;
		onOpenChat?: (chatId: string) => void;
		actions?: Snippet<[WorkflowTraceNode]>;
	} = $props();
	let width = $state(0);
	const wide = $derived(width >= WIDE_TRACE_PX);
	const graphAvailable = $derived(!model.exceedsGraphBudget);
	const showGraph = $derived(visible && graphAvailable && viewState.view === 'graph');
</script>

<div class="flex h-full min-h-0 flex-col" {@attach retainedLayoutWidth((next) => (width = next))} data-workflow-trace={traceId}>
	<div class="flex shrink-0 items-center gap-1 border-b border-border px-2 py-1" role="toolbar" aria-label={m.workflow_trace_view_label()}>
		<button
			type="button"
			class="rounded px-2 py-0.5 text-xs hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
			class:bg-accent={viewState.view === 'graph' && graphAvailable}
			aria-pressed={viewState.view === 'graph' && graphAvailable}
			disabled={!graphAvailable}
			onclick={() => viewState.setView('graph')}>{m.workflow_trace_graph()}</button
		>
		<button
			type="button"
			class="rounded px-2 py-0.5 text-xs hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			class:bg-accent={viewState.view === 'list' || !graphAvailable}
			aria-pressed={viewState.view === 'list' || !graphAvailable}
			onclick={() => viewState.setView('list')}>{m.workflow_trace_list()}</button
		>
		{#if !graphAvailable}
			<span class="ml-2 text-xs text-muted-foreground" role="status">
				{m.workflow_trace_graph_budget({ count: model.nodes.length })}
			</span>
		{/if}
	</div>
	<div class="flex min-h-0 flex-1" class:flex-col={!wide}>
		<div class="relative min-h-0 min-w-0 flex-1">
			{#if visible && model.nodes.length === 0}
				<p class="p-3 text-xs text-muted-foreground" role="status">{m.workflow_trace_empty()}</p>
			{:else if showGraph}
				<SvelteFlowProvider>
					<WorkflowTraceGraph {model} {viewState} flowId={`${traceId}-graph`} />
				</SvelteFlowProvider>
			{:else if visible && (viewState.view === 'list' || !graphAvailable)}
				<WorkflowTraceList {model} {viewState} listId={`${traceId}-list`} />
			{/if}
		</div>
		{#if visible}
			<div
				class="min-h-0 shrink-0 border-border"
				class:w-72={wide}
				class:border-l={wide}
				class:max-h-[45%]={!wide}
				class:border-t={!wide}
			>
				<WorkflowTraceInspector {model} {viewState} {onShowSource} {onOpenChat} {actions} />
			</div>
		{/if}
	</div>
</div>
