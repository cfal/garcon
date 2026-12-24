import { describe, expect, it } from 'vitest';
import {
	adjacentNodeId,
	buildWorkflowTraceModel,
	nodePosition,
	WORKFLOW_GRAPH_NODE_BUDGET,
} from '../trace/workflow-trace-model.js';
import { pendingDecision, reviewLoopTrace } from './workflow-fixtures.js';

describe('workflow trace model', () => {
	it('separates causal edges from fork lineage and labels choices', () => {
		const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), []);
		const forks = model.edges.filter((edge) => edge.kind === 'fork');
		expect(forks.map((edge) => [edge.source, edge.target])).toEqual([
			['op-write', 'op-fix-1'],
			['op-fix-1', 'op-fix-2'],
		]);
		const choice = model.edges.find((edge) => edge.target === 'op-fix-1' && edge.kind === 'cause');
		expect(choice).toMatchObject({ source: 'op-review-1', label: 'changes_requested' });
		expect(model.byId.get('op-fix-2')?.resultText).toBe('Synthetic draft C');
	});

	it('lays out activations deterministically and keeps earlier positions when results append', () => {
		const trace = reviewLoopTrace();
		const partial = buildWorkflowTraceModel('simulation', trace.slice(0, 3), []);
		const full = buildWorkflowTraceModel('simulation', trace, []);
		for (const node of partial.nodes) {
			expect(nodePosition(full.byId.get(node.id)!)).toEqual(nodePosition(node));
		}
		expect(full.nodes.map((node) => node.layer)).toEqual([0, 1, 2, 3, 4, 5]);
	});

	it('gives simulated operations no live capabilities', () => {
		const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), [
			pendingDecision('op-review-3', 3),
		]);
		for (const node of model.nodes) expect(node.capabilities).toEqual({ kind: 'simulation' });
		expect(model.byId.get('op-review-3')?.awaiting).toBe(true);
	});

	it('exposes chat links only for confirmed attempts and actions only while the run is active', () => {
		const trace = reviewLoopTrace();
		trace[0] = {
			...trace[0],
			attempts: [
				{ number: 1, status: 'failed' },
				{ number: 2, status: 'completed', chatId: '1700000000000001' },
			],
		};
		trace[1] = { ...trace[1], status: 'unknown', attempts: [{ number: 1, status: 'unknown', outstandingUnknown: true, canAbandon: true }] };
		trace[2] = { ...trace[2], status: 'failed', attempts: [{ number: 1, status: 'failed', canRetry: true }] };
		trace[5] = { ...trace[5], status: 'pending' };
		const pending = [pendingDecision('op-review-3', 3)];
		const active = buildWorkflowTraceModel('live', trace, pending, { runActive: true, runAbandonable: true });
		expect(active.byId.get('op-write')?.capabilities).toMatchObject({
			kind: 'live',
			chatId: '1700000000000001',
		});
		expect(active.byId.get('op-review-1')?.capabilities).toMatchObject({ abandonAttempt: 1, retryAttempt: null });
		expect(active.byId.get('op-fix-1')?.capabilities).toMatchObject({ retryAttempt: 1, chatId: null });
		expect(active.byId.get('op-review-3')?.capabilities).toMatchObject({ canDecide: true });
		const settled = buildWorkflowTraceModel('live', trace, pending, { runActive: false, runAbandonable: false });
		expect(settled.byId.get('op-review-3')?.capabilities).toMatchObject({
			canDecide: false,
			retryAttempt: null,
			abandonAttempt: null,
		});
		expect(settled.byId.get('op-review-1')?.capabilities).toMatchObject({ abandonAttempt: null });
		const stopped = buildWorkflowTraceModel('live', trace, pending, { runActive: false, runAbandonable: true });
		expect(stopped.byId.get('op-review-1')?.capabilities).toMatchObject({ abandonAttempt: 1, retryAttempt: null });
		expect(stopped.byId.get('op-review-3')?.capabilities).toMatchObject({ canDecide: false });
	});

	it.each(['resume_agent', 'agent'] as const)('does not infer retry from failed %s attempts', (kind) => {
		const operation = { ...reviewLoopTrace()[0], kind, status: 'failed' as const, attempts: [
			{ number: 1, status: 'failed' as const, canRetry: true },
			{ number: 2, status: 'failed' as const },
		] };
		const model = buildWorkflowTraceModel('live', [operation], [], { runActive: true, runAbandonable: true });
		expect(model.nodes[0].capabilities).toMatchObject({ retryAttempt: null, abandonAttempt: null });
	});

	it.each([false, undefined])('does not offer abandonment without explicit eligibility (%s)', (canAbandon) => {
		const trace = reviewLoopTrace().slice(0, 1);
		trace[0] = { ...trace[0], status: 'unknown', attempts: [{ number: 1, status: 'unknown', outstandingUnknown: true, canAbandon }] };
		const model = buildWorkflowTraceModel('live', trace, [], { runActive: false, runAbandonable: true });
		expect(model.byId.get('op-write')?.capabilities).toMatchObject({ abandonAttempt: null });
		expect(model.byId.get('op-write')?.operation.attempts[0].status).toBe('unknown');
	});

	it('offers operator additions only from live run additions on an active run', () => {
		const trace = reviewLoopTrace();
		trace[1] = { ...trace[1], status: 'running', attempts: [{ number: 1, status: 'running' }] };
		const additions = { actionIds: ['verify'], openSignals: { 'op-review-1': ['finding'] } };
		const active = buildWorkflowTraceModel('live', trace, [], { runActive: true, runAbandonable: true, additions });
		expect(active.byId.get('op-write')?.capabilities).toMatchObject({ addActionIds: ['verify'], openSignals: [] });
		expect(active.byId.get('op-review-1')?.capabilities).toMatchObject({
			addActionIds: [],
			openSignals: ['finding'],
		});
		const settled = buildWorkflowTraceModel('live', trace, [], { runActive: false, runAbandonable: true, additions });
		const absent = buildWorkflowTraceModel('live', trace, [], { runActive: true, runAbandonable: true });
		for (const model of [settled, absent]) {
			for (const node of model.nodes) expect(node.capabilities).toMatchObject({ addActionIds: [], openSignals: [] });
		}
	});

	it('ignores edges to operations outside a truncated trace', () => {
		const trace = reviewLoopTrace().slice(2);
		const model = buildWorkflowTraceModel('simulation', trace, []);
		expect(model.edges.every((edge) => model.byId.has(edge.source))).toBe(true);
		expect(model.byId.get('op-fix-1')?.layer).toBe(0);
	});

	it('keeps graph edges from later operations without treating them as already laid out', () => {
		const [first, second] = reviewLoopTrace();
		const trace = [{ ...first, causes: [{ kind: 'completion' as const, operationId: second.id }] }, second];
		const model = buildWorkflowTraceModel('simulation', trace, []);
		expect(model.edges.map(({ source, target }) => [source, target])).toEqual([
			[second.id, first.id], [first.id, second.id],
		]);
		expect(model.nodes.map((node) => node.layer)).toEqual([0, 1]);
	});

	it('flags traces beyond the graph rendering budget', () => {
		const base = reviewLoopTrace()[0];
		const trace = Array.from({ length: WORKFLOW_GRAPH_NODE_BUDGET + 1 }, (_, index) => ({
			...base,
			id: `op-${index}`,
			occurrence: index + 1,
		}));
		expect(buildWorkflowTraceModel('simulation', trace, []).exceedsGraphBudget).toBe(true);
	});

	it('moves list selection within bounds', () => {
		const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), []);
		expect(adjacentNodeId(model, null, 1)).toBe('op-write');
		expect(adjacentNodeId(model, null, -1)).toBe('op-review-3');
		expect(adjacentNodeId(model, 'op-write', -1)).toBe('op-write');
		expect(adjacentNodeId(model, 'op-write', 1)).toBe('op-review-1');
	});
});
