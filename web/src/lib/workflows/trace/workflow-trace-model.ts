import type { JsonValue } from '$shared/json';
import type {
	WorkflowOperationKind,
	WorkflowOperationStatus,
	WorkflowPendingFixture,
	WorkflowRunAdditions,
	WorkflowSourceRef,
	WorkflowTraceOperation,
} from '$shared/workflow-types';
import { liveWorkflowChatId } from './workflow-live-chat-id.js';

export const WORKFLOW_GRAPH_NODE_BUDGET = 400;
export const WORKFLOW_GRAPH_LAYER_SPACING = 128;
export const WORKFLOW_GRAPH_LANE_SPACING = 240;
export const WORKFLOW_STOP_ACTION_ID = 'workspace:stop_agent';

export type WorkflowTraceOrigin = 'simulation' | 'live';

export type WorkflowTraceCapabilities =
	| { readonly kind: 'simulation' }
	| {
			readonly kind: 'live';
			readonly chatId: string | null;
			readonly canDecide: boolean;
			readonly retryAttempt: number | null;
			readonly abandonAttempt: number | null;
			readonly addActionIds: readonly string[];
			readonly openSignals: readonly string[];
	  };

export interface WorkflowTraceNode {
	readonly id: string;
	readonly kind: WorkflowOperationKind;
	readonly actionId: string;
	readonly branchPath: readonly string[];
	readonly occurrence: number;
	readonly status: WorkflowOperationStatus;
	readonly awaiting: boolean;
	readonly layer: number;
	readonly lane: number;
	readonly source: WorkflowSourceRef | null;
	readonly forkFrom: string | null;
	readonly resultText: string | null;
	readonly capabilities: WorkflowTraceCapabilities;
	readonly operation: WorkflowTraceOperation;
}

export type WorkflowTraceEdgeKind = 'cause' | 'fork';

export interface WorkflowTraceEdge {
	readonly id: string;
	readonly source: string;
	readonly target: string;
	readonly kind: WorkflowTraceEdgeKind;
	readonly label: string;
}

export interface WorkflowTraceModel {
	readonly origin: WorkflowTraceOrigin;
	readonly nodes: readonly WorkflowTraceNode[];
	readonly edges: readonly WorkflowTraceEdge[];
	readonly byId: ReadonlyMap<string, WorkflowTraceNode>;
	readonly exceedsGraphBudget: boolean;
}

export interface WorkflowLiveTraceContext {
	readonly runActive: boolean;
	readonly runAbandonable: boolean;
	readonly additions?: WorkflowRunAdditions;
}

export function resultText(result: JsonValue | undefined): string | null {
	if (result === undefined || result === null) return null;
	if (typeof result !== 'object' || Array.isArray(result)) return null;
	const text = (result as Readonly<Record<string, JsonValue>>).text;
	return typeof text === 'string' ? text : null;
}

export function branchLabel(branchPath: readonly string[]): string {
	return branchPath.length === 0 ? '' : branchPath.join(' / ');
}

function causeEdges(operation: WorkflowTraceOperation): WorkflowTraceEdge[] {
	const edges: WorkflowTraceEdge[] = [];
	operation.causes.forEach((cause, index) => {
		const id = `${operation.id}:cause:${index}`;
		switch (cause.kind) {
			case 'entry':
				return;
			case 'completion':
				edges.push({ id, source: cause.operationId, target: operation.id, kind: 'cause', label: '' });
				return;
			case 'choice':
				edges.push({
					id,
					source: cause.operationId,
					target: operation.id,
					kind: 'cause',
					label: cause.choiceId,
				});
				return;
			case 'signal':
				edges.push({
					id,
					source: cause.operationId,
					target: operation.id,
					kind: 'cause',
					label: `${cause.signalId} ${cause.itemKey}`,
				});
				return;
			case 'join':
				cause.memberRefs.forEach((member, memberIndex) => {
					edges.push({
						id: `${id}:${memberIndex}`,
						source: member,
						target: operation.id,
						kind: 'cause',
						label: cause.groupId,
					});
				});
		}
	});
	if (operation.forkFrom) {
		edges.push({
			id: `${operation.id}:fork`,
			source: operation.forkFrom,
			target: operation.id,
			kind: 'fork',
			label: '',
		});
	}
	return edges;
}

function liveCapabilities(
	operation: WorkflowTraceOperation,
	awaiting: boolean,
	context: WorkflowLiveTraceContext,
): WorkflowTraceCapabilities {
	let confirmedChat = null;
	for (let index = operation.attempts.length - 1; index >= 0 && !confirmedChat; index -= 1) {
		confirmedChat = liveWorkflowChatId(operation.attempts[index].chatId);
	}
	const latest = operation.attempts.at(-1);
	return {
		kind: 'live',
		chatId: confirmedChat,
		canDecide: context.runActive && awaiting && operation.kind === 'user_decision',
		retryAttempt:
			context.runActive &&
			operation.status === 'failed' &&
			latest?.status === 'failed' &&
			!(operation.kind === 'workspace' && operation.actionId === WORKFLOW_STOP_ACTION_ID)
				? latest.number
				: null,
		abandonAttempt:
			context.runAbandonable && latest?.status === 'unknown' && latest.outstandingUnknown === true
				? latest.number
				: null,
		addActionIds:
			context.runActive && operation.status === 'completed' ? (context.additions?.actionIds ?? []) : [],
		openSignals: context.runActive ? (context.additions?.openSignals[operation.id] ?? []) : [],
	};
}

export function buildWorkflowTraceModel(
	origin: WorkflowTraceOrigin,
	trace: readonly WorkflowTraceOperation[],
	pending: readonly WorkflowPendingFixture[],
	live: WorkflowLiveTraceContext = { runActive: false, runAbandonable: false },
): WorkflowTraceModel {
	const exceedsGraphBudget = trace.length > WORKFLOW_GRAPH_NODE_BUDGET;
	const graph = exceedsGraphBudget
		? null
		: {
				operationIds: new Set(trace.map((operation) => operation.id)),
				laneCounts: new Map<number, number>(),
			};
	const awaitingIds = new Set(pending.map((entry) => entry.operationId));
	const edges: WorkflowTraceEdge[] = [];
	const nodes: WorkflowTraceNode[] = [];
	const byId = new Map<string, WorkflowTraceNode>();
	for (const operation of trace) {
		let layer = 0;
		let lane = 0;
		if (graph) {
			for (const edge of causeEdges(operation)) {
				if (!graph.operationIds.has(edge.source)) continue;
				edges.push(edge);
				layer = Math.max(layer, (byId.get(edge.source)?.layer ?? -1) + 1);
			}
			lane = graph.laneCounts.get(layer) ?? 0;
			graph.laneCounts.set(layer, lane + 1);
		}
		const awaiting = awaitingIds.has(operation.id);
		const node: WorkflowTraceNode = {
			id: operation.id,
			kind: operation.kind,
			actionId: operation.actionId,
			branchPath: operation.branchPath,
			occurrence: operation.occurrence,
			status: operation.status,
			awaiting,
			layer,
			lane,
			source: operation.source ?? null,
			forkFrom: operation.forkFrom ?? null,
			resultText: resultText(operation.result),
			capabilities:
				origin === 'simulation' ? { kind: 'simulation' } : liveCapabilities(operation, awaiting, live),
			operation,
		};
		nodes.push(node);
		byId.set(node.id, node);
	}
	return {
		origin,
		nodes,
		edges,
		byId,
		exceedsGraphBudget,
	};
}

export function nodePosition(node: Pick<WorkflowTraceNode, 'layer' | 'lane'>): {
	x: number;
	y: number;
} {
	return { x: node.lane * WORKFLOW_GRAPH_LANE_SPACING, y: node.layer * WORKFLOW_GRAPH_LAYER_SPACING };
}

export function adjacentNodeId(
	model: WorkflowTraceModel,
	currentId: string | null,
	direction: 1 | -1,
): string | null {
	if (model.nodes.length === 0) return null;
	const index = currentId ? model.nodes.findIndex((node) => node.id === currentId) : -1;
	if (index < 0) return model.nodes[direction === 1 ? 0 : model.nodes.length - 1].id;
	const next = Math.max(0, Math.min(model.nodes.length - 1, index + direction));
	return model.nodes[next].id;
}
