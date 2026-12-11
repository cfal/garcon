import { MarkerType, type Edge, type Node } from '@xyflow/svelte';
import {
	nodePosition,
	type WorkflowTraceModel,
	type WorkflowTraceNode,
	type WorkflowTraceOrigin,
} from '$lib/workflows/trace/workflow-trace-model.js';

export const WORKFLOW_FLOW_NODE_WIDTH = 200;
export const WORKFLOW_FLOW_NODE_HEIGHT = 84;

export type WorkflowFlowNode = Node<
	{ node: WorkflowTraceNode; origin: WorkflowTraceOrigin; selected: boolean },
	'workflowOperation'
>;

export function workflowFlowNodes(
	model: WorkflowTraceModel,
	selectedId: string | null,
): WorkflowFlowNode[] {
	return model.nodes.map((node) => ({
		id: node.id,
		type: 'workflowOperation',
		position: nodePosition(node),
		width: WORKFLOW_FLOW_NODE_WIDTH,
		height: WORKFLOW_FLOW_NODE_HEIGHT,
		draggable: false,
		connectable: false,
		selectable: false,
		focusable: false,
		data: { node, origin: model.origin, selected: node.id === selectedId },
	}));
}

export function workflowFlowEdges(model: WorkflowTraceModel, forkLabel: string): Edge[] {
	return model.edges.map((edge) => ({
		id: edge.id,
		source: edge.source,
		target: edge.target,
		type: 'smoothstep',
		...(edge.kind === 'fork' ? { sourceHandle: 'fork-out', targetHandle: 'fork-in' } : {}),
		label: edge.kind === 'fork' ? forkLabel : edge.label || undefined,
		markerEnd: { type: MarkerType.ArrowClosed },
		selectable: false,
		focusable: false,
		class: edge.kind === 'fork' ? 'workflow-edge-fork' : 'workflow-edge-cause',
		data: { kind: edge.kind },
	}));
}
