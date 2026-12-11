<script lang="ts">
	import { Handle, Position, type NodeProps } from '@xyflow/svelte';
	import type { WorkflowFlowNode } from './workflow-trace-flow.js';
	import {
		operationBranchLabel,
		operationKindLabel,
		operationLabel,
		operationStatusLabel,
		statusTone,
	} from './workflow-labels.js';

	let { data }: NodeProps<WorkflowFlowNode> = $props();
	const node = $derived(data.node);
	const tone = $derived(statusTone(node.status, node.awaiting));
</script>

<div
	class="workflow-trace-node h-full w-full overflow-hidden rounded-md border-2 bg-card px-2 py-1.5 text-left text-xs shadow-sm"
	class:workflow-trace-node-simulation={data.origin === 'simulation'}
	class:workflow-trace-node-selected={data.selected}
	data-workflow-node={node.id}
	data-workflow-node-status={node.status}
	data-tone={tone}
>
	<Handle type="target" position={Position.Top} isConnectable={false} class="workflow-trace-handle" />
	<div class="flex items-center justify-between gap-2">
		<span class="truncate font-semibold text-foreground">{operationLabel(node)}</span>
		<span class="shrink-0 text-[10px] uppercase tracking-wide text-muted-foreground">
			{operationKindLabel(node.kind)}
		</span>
	</div>
	<div class="mt-1 flex items-center gap-1.5">
		<span class="workflow-status-shape" data-tone={tone} aria-hidden="true"></span>
		<span class="truncate text-muted-foreground">{operationStatusLabel(node.status, node.awaiting)}</span>
	</div>
	{#if node.branchPath.length > 0}
		<div class="mt-0.5 truncate text-[10px] text-muted-foreground">
			{operationBranchLabel(node.branchPath)}
		</div>
	{/if}
	<Handle type="source" position={Position.Bottom} isConnectable={false} class="workflow-trace-handle" />
	<Handle
		id="fork-out"
		type="source"
		position={Position.Left}
		isConnectable={false}
		class="workflow-trace-handle"
	/>
	<Handle
		id="fork-in"
		type="target"
		position={Position.Left}
		isConnectable={false}
		class="workflow-trace-handle"
	/>
</div>
