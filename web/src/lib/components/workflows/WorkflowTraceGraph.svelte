<script lang="ts">
	import { SvelteFlow, Background, getNodesBounds, getViewportForBounds, useSvelteFlow, type Edge } from '@xyflow/svelte';
	import { onDestroy, untrack } from 'svelte';
	import '@xyflow/svelte/dist/base.css';
	import Maximize from '@lucide/svelte/icons/maximize';
	import ZoomIn from '@lucide/svelte/icons/zoom-in';
	import ZoomOut from '@lucide/svelte/icons/zoom-out';
	import type { WorkflowTraceModel } from '$lib/workflows/trace/workflow-trace-model.js';
	import type {
		WorkflowCamera,
		WorkflowTraceViewState,
	} from '$lib/workflows/trace/workflow-trace-view-state.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { WORKFLOW_FLOW_NODE_HEIGHT, WORKFLOW_FLOW_NODE_WIDTH, workflowFlowEdges, workflowFlowNodes, type WorkflowFlowNode } from './workflow-trace-flow.js';
	import WorkflowTraceNodeView from './WorkflowTraceNodeView.svelte';

	let {
		model,
		viewState,
		flowId,
	}: {
		model: WorkflowTraceModel;
		viewState: WorkflowTraceViewState;
		flowId: string;
	} = $props();
	const nodeTypes = { workflowOperation: WorkflowTraceNodeView };
	const flow = useSvelteFlow<WorkflowFlowNode>();
	let nodes = $state.raw<WorkflowFlowNode[]>([]);
	let edges = $state.raw<Edge[]>([]);
	let initialized = $state(false);
	let width = $state(0);
	let height = $state(0);
	const hasNodes = $derived(model.nodes.length > 0);
	let viewportApplied = false;
	let mounted = true;
	let liveCamera: WorkflowCamera | null = null;

	$effect(() => {
		const current = model;
		const selectedId = viewState.selectedId;
		untrack(() => (nodes = workflowFlowNodes(current, selectedId)));
	});

	$effect(() => {
		const current = model;
		untrack(() => (edges = workflowFlowEdges(current, m.workflow_edge_fork())));
	});

	$effect(() => {
		if (!initialized || !width || !height || !hasNodes) return;
		const frame = requestAnimationFrame(() => {
			const previous = viewState.viewportSize;
			const resized = previous && (previous.width !== width || previous.height !== height);
			viewState.viewportSize = { width, height };
			const camera = liveCamera ?? viewState.camera;
			const restore = !viewportApplied;
			viewportApplied = true;
			if (!camera) {
				if (restore) void flow.fitView({ padding: 0.2, maxZoom: 1, minZoom: 0.5 }).then(recordCurrent);
				return;
			}
			const selected = nodes.find((node) => node.id === viewState.selectedId);
			const targets = selected ? [selected] : nodes;
			if (resized && !targets.some((node) => fits(node, camera))) {
				liveCamera = getViewportForBounds(getNodesBounds(targets), width, height, 0.2, camera.zoom, 0.2);
				void flow.setViewport(liveCamera);
				commitCamera();
			} else if (restore) {
				liveCamera = camera;
				void flow.setViewport(camera);
			}
		});
		return () => cancelAnimationFrame(frame);
	});

	function fits({ position }: WorkflowFlowNode, camera: WorkflowCamera): boolean {
		const left = position.x * camera.zoom + camera.x;
		const top = position.y * camera.zoom + camera.y;
		return left >= 0 && top >= 0 &&
			left + WORKFLOW_FLOW_NODE_WIDTH * camera.zoom <= width &&
			top + WORKFLOW_FLOW_NODE_HEIGHT * camera.zoom <= height;
	}

	function record(viewport: WorkflowCamera): void {
		if (!mounted || !viewportApplied) return;
		liveCamera = { x: viewport.x, y: viewport.y, zoom: viewport.zoom };
	}

	function recordCurrent(): void {
		if (!mounted) return;
		record(flow.getViewport());
		commitCamera();
	}

	function commitCamera(): void {
		if (liveCamera) viewState.setCamera(liveCamera);
	}

	function userMoved(event: unknown, viewport: WorkflowCamera): void {
		if (event) record(viewport);
	}

	function userMoveEnded(event: unknown): void {
		if (event) recordCurrent();
	}

	onDestroy(() => {
		mounted = false;
		commitCamera();
	});
</script>

<div class="relative h-full w-full max-sm:flex max-sm:flex-col">
	<div class="workflow-trace-flow h-full w-full max-sm:min-h-0 max-sm:flex-1"
		bind:clientWidth={width}
		bind:clientHeight={height}
		data-workflow-graph={flowId}
	>
		<SvelteFlow
			bind:nodes
			bind:edges
			{nodeTypes}
			id={flowId}
			nodesDraggable={false}
			nodesConnectable={false}
			elementsSelectable={false}
			deleteKey={null}
			disableKeyboardA11y
			minZoom={0.2}
			maxZoom={2}
			zoomOnDoubleClick={false}
			panOnScroll
			panOnDrag
			oninit={() => (initialized = true)}
			onnodeclick={({ node }) => viewState.select(node.id)}
			onpaneclick={() => viewState.select(null)}
			onmove={userMoved}
			onmoveend={userMoveEnded}
		>
			<Background patternColor="hsl(var(--border))" gap={24} />
		</SvelteFlow>
	</div>
	<div class="max-sm:shrink-0 max-sm:self-start max-sm:ml-2 max-sm:my-1 sm:absolute sm:bottom-2 sm:left-2 flex gap-1 rounded-md border border-border bg-card p-0.5 shadow-sm">
		<button
			type="button"
			class="flex size-11 sm:pointer-fine:size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-label={m.workflow_graph_zoom_in()}
			title={m.workflow_graph_zoom_in()}
			onclick={() => void flow.zoomIn().then(recordCurrent)}><ZoomIn class="h-3.5 w-3.5" /></button
		>
		<button
			type="button"
			class="flex size-11 sm:pointer-fine:size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-label={m.workflow_graph_zoom_out()}
			title={m.workflow_graph_zoom_out()}
			onclick={() => void flow.zoomOut().then(recordCurrent)}><ZoomOut class="h-3.5 w-3.5" /></button
		>
		<button
			type="button"
			class="flex size-11 sm:pointer-fine:size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-label={m.workflow_graph_fit()}
			title={m.workflow_graph_fit()}
			onclick={() => void flow.fitView({ padding: 0.2, maxZoom: 1 }).then(recordCurrent)}
			><Maximize class="h-3.5 w-3.5" /></button
		>
	</div>
</div>
