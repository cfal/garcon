import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { WorkflowCause } from '$shared/workflow-types';
import {
	buildWorkflowTraceModel,
	WORKFLOW_GRAPH_NODE_BUDGET,
} from '$lib/workflows/trace/workflow-trace-model.js';
import { WorkflowTraceViewState } from '$lib/workflows/trace/workflow-trace-view-state.svelte.js';
import { pendingDecision, reviewLoopTrace } from '$lib/workflows/__tests__/workflow-fixtures.js';
import * as traceFlow from '../workflow-trace-flow.js';
import WorkflowTrace from '../WorkflowTrace.svelte';

afterEach(cleanup);

describe('WorkflowTrace', () => {
	it('shares selection between list, graph and inspector', async () => {
		const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), []);
		const viewState = new WorkflowTraceViewState({ view: 'list', selectedId: null, camera: null });
		const rendered = render(WorkflowTrace, { model, viewState, visible: true, traceId: 'trace-test' });
		const list = screen.getByRole('listbox', { name: 'Operations' });
		list.focus();
		await fireEvent.keyDown(list, { key: 'ArrowDown' });
		await fireEvent.keyDown(list, { key: 'ArrowDown' });
		await fireEvent.keyDown(list, { key: 'ArrowDown' });
		expect(viewState.selectedId).toBe('op-fix-1');
		expect(list.getAttribute('aria-activedescendant')).toBe('trace-test-list-option-op-fix-1');
		const inspector = screen.getByRole('region', { name: 'Operation details' });
		expect(inspector.textContent).toContain('fix #1');
		expect(inspector.textContent).toContain('Forked from');
		expect(inspector.textContent).toContain('Synthetic draft B');
		await fireEvent.click(screen.getByRole('button', { name: 'write #1' }));
		expect(viewState.selectedId).toBe('op-write');
		await fireEvent.click(screen.getByRole('button', { name: 'Graph' }));
		expect(viewState.view).toBe('graph');
		await waitFor(() =>
			expect(rendered.container.querySelector('[data-workflow-node="op-write"]')).not.toBeNull(),
		);
		expect(
			rendered.container
				.querySelector('[data-workflow-node="op-write"]')
				?.classList.contains('workflow-trace-node-selected'),
		).toBe(true);
	});

	it('keeps the live camera when a desktop trace mounts before its tab has a width', async () => {
		const width = vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockImplementation(function (this: HTMLElement) {
			if (this.hasAttribute('data-workflow-trace')) return 0;
			return this.parentElement?.parentElement?.classList.contains('flex-col') ? 1080 : 792;
		});
		const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockImplementation(function (this: HTMLElement) {
			return this.parentElement?.parentElement?.classList.contains('flex-col') ? 391 : 710;
		});
		try {
			const model = buildWorkflowTraceModel('live', reviewLoopTrace(), []);
			const camera = { x: 296, y: 313, zoom: 1 };
			const viewState = new WorkflowTraceViewState({ view: 'graph', selectedId: 'op-write', camera });
			viewState.viewportSize = { width: 792, height: 710 };
			const rendered = render(WorkflowTrace, { model, viewState, visible: false, traceId: 'desktop' });
			await rendered.rerender({ visible: true });
			await waitFor(() =>
				expect(rendered.container.querySelector<HTMLElement>('.svelte-flow__viewport')?.style.transform)
					.toBe('translate(296px, 313px) scale(1)'),
			);
			expect(viewState.camera).toEqual(camera);
			expect(viewState.selectedId).toBe('op-write');
		} finally {
			width.mockRestore();
			height.mockRestore();
		}
	});

	it('restores a deliberate pan at the same size and refits a clipped selection on a phone', async () => {
		const width = vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(800);
		const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(700);
		try {
			const model = buildWorkflowTraceModel('live', reviewLoopTrace(), []);
			const camera = { x: 100, y: 325, zoom: 1 };
			const viewState = new WorkflowTraceViewState({ view: 'graph', selectedId: 'op-write', camera });
			const rendered = render(WorkflowTrace, { model, viewState, visible: true, traceId: 'resize' });
			const transform = () => rendered.container.querySelector<HTMLElement>('.svelte-flow__viewport')?.style.transform;
			await waitFor(() => expect(transform()).toContain('translate(100px, 325px)'));
			await rendered.rerender({ visible: false });
			await rendered.rerender({ visible: true });
			await waitFor(() => expect(transform()).toContain('translate(100px, 325px)'));
			await rendered.rerender({ visible: false });
			width.mockReturnValue(320);
			height.mockReturnValue(300);
			await rendered.rerender({ visible: true });
			await waitFor(() => expect(transform()).toContain('translate(60px, 108px)'));
		} finally {
			width.mockRestore();
			height.mockRestore();
		}
	});

	it('keeps a newer pan when a previous gesture ends before the graph hides', async () => {
		const width = vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(800);
		const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(600);
		try {
			const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), []);
			const camera = { x: 300, y: 60, zoom: 0.9 };
			const viewState = new WorkflowTraceViewState({ view: 'graph', selectedId: null, camera });
			const rendered = render(WorkflowTrace, { model, viewState, visible: true, traceId: 'pan' });
			await waitFor(() =>
				expect(rendered.container.querySelector<HTMLElement>('.svelte-flow__viewport')?.style.transform)
					.toContain('translate(300px, 60px)'),
			);
			const pane = rendered.container.querySelector('.svelte-flow__pane')!;
			const start = { view: window, clientX: 100, clientY: 100, buttons: 1 };
			vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
			await fireEvent.mouseDown(pane, start);
			await fireEvent.mouseUp(window, { ...start, buttons: 0 });
			await fireEvent.mouseDown(pane, start);
			await fireEvent.mouseMove(window, { ...start, clientX: 60, clientY: 125 });
			vi.advanceTimersToNextTimer();
			await fireEvent.mouseUp(window, { view: window, clientX: 60, clientY: 125 });
			await rendered.rerender({ visible: false });
			expect(viewState.camera).toEqual({ x: 260, y: 85, zoom: 0.9 });
			viewState.setCamera(camera);
			vi.runOnlyPendingTimers();
			expect(viewState.camera).toEqual(camera);
		} finally {
			if (vi.isFakeTimers()) vi.runOnlyPendingTimers();
			vi.useRealTimers();
			width.mockRestore();
			height.mockRestore();
		}
	});

	it('updates graph selection without remapping edges', async () => {
		const mapEdges = vi.spyOn(traceFlow, 'workflowFlowEdges');
		try {
			const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), []);
			const viewState = new WorkflowTraceViewState({ view: 'graph', selectedId: null, camera: null });
			const { container } = render(WorkflowTrace, {
				model, viewState, visible: true, traceId: 'trace-edges',
			});
			const writeNode = () => container.querySelector('[data-workflow-node="op-write"]');
			await waitFor(() => expect(writeNode()).not.toBeNull());
			const initialCalls = mapEdges.mock.calls.length;
			expect(initialCalls).toBeGreaterThan(0);
			viewState.select('op-write');
			await waitFor(() => expect(writeNode()?.classList.contains('workflow-trace-node-selected')).toBe(true));
			expect(mapEdges).toHaveBeenCalledTimes(initialCalls);
		} finally {
			mapEdges.mockRestore();
		}
	});

	it('skips graph work above the cap and still inspects a join and its live decision', async () => {
		const [base, decision] = reviewLoopTrace();
		const members = Array.from({ length: WORKFLOW_GRAPH_NODE_BUDGET }, (_, index) => ({
			...base,
			id: `member-${index}`,
			occurrence: index + 1,
		}));
		const causes = vi.fn((): WorkflowCause[] => [
			{ kind: 'join', groupId: 'fan-in', memberRefs: members.map((member) => member.id) },
			{ kind: 'completion', operationId: members[0].id },
		]);
		const joined = {
			...decision,
			status: 'pending' as const,
			get causes() {
				return causes();
			},
		};
		const model = buildWorkflowTraceModel('live', [...members, joined], [pendingDecision(joined.id, 1)], {
			runActive: true,
			runAbandonable: false,
		});
		expect(causes).not.toHaveBeenCalled();
		expect(model.edges).toEqual([]);
		expect(model.byId.get(joined.id)).toMatchObject({ capabilities: { canDecide: true } });
		const viewState = new WorkflowTraceViewState({ view: 'graph', selectedId: joined.id, camera: null });
		const { container } = render(WorkflowTrace, {
			model, viewState, visible: true, traceId: 'trace-large',
		});
		expect(screen.getByRole('button', { name: 'Graph' })).toHaveProperty('disabled', true);
		expect(container.querySelector('[data-workflow-graph]')).toBeNull();
		const list = screen.getByRole('listbox', { name: 'Operations' });
		expect(list.firstElementChild?.getAttribute('data-workflow-list-item')).toBe(members[0].id);
		expect(list.lastElementChild?.getAttribute('data-workflow-list-item')).toBe(joined.id);
		expect(list.children).toHaveLength(WORKFLOW_GRAPH_NODE_BUDGET + 1);
		const inspector = screen.getByRole('region', { name: 'Operation details' });
		expect(inspector.textContent).toContain(`Join fan-in (${WORKFLOW_GRAPH_NODE_BUDGET} results)`);
		expect(inspector.textContent).toContain('Awaiting response');
		await fireEvent.click(within(inspector).getByRole('button', { name: 'write #1 completed' }));
		expect(viewState.selectedId).toBe(members[0].id);
	});

	it('keeps simulator-issued chat and turn addresses visible as inert evidence', () => {
		const trace = reviewLoopTrace();
		const chatId = 'sim:sim/1:1';
		const turnId = 'sim-turn:sim/1:1';
		trace[0] = { ...trace[0], kind: 'start-agent', result: { chat_id: chatId, turn_id: turnId },
			attempts: [{ number: 1, status: 'completed', chatId }] };
		const model = buildWorkflowTraceModel('simulation', trace, []);
		const viewState = new WorkflowTraceViewState({ view: 'list', selectedId: 'op-write', camera: null });
		const onOpenChat = vi.fn();
		render(WorkflowTrace, { model, viewState, visible: true, traceId: 'trace-sim', onOpenChat });
		const inspector = screen.getByRole('region', { name: 'Operation details' });
		expect(inspector.textContent).toContain(chatId);
		expect(inspector.textContent).toContain(turnId);
		expect(screen.queryByRole('button', { name: 'Open chat' })).toBeNull();
		expect(screen.queryByRole('link')).toBeNull();
		expect(onOpenChat).not.toHaveBeenCalled();
	});

	it('marks cut-off Shell output beside a preview that cannot reach its capture flag', () => {
		const output = 'b'.repeat(65_536);
		for (const complete of [false, true]) {
			const trace = reviewLoopTrace();
			trace[0] = {
				...trace[0],
				kind: 'shell',
				result: undefined,
				turn: {
					kind: 'shell',
					chatId: '1700000000000001',
					turnId: 'turn-shell',
					delivery: 'started',
					status: 'completed',
					error: null,
					exitCode: 0,
					output,
					complete,
				},
			};
			const model = buildWorkflowTraceModel('live', trace, []);
			const viewState = new WorkflowTraceViewState({ view: 'list', selectedId: 'op-write', camera: null });
			const rendered = render(WorkflowTrace, { model, viewState, visible: true, traceId: `trace-shell-${complete}` });
			const inspector = screen.getByRole('region', { name: 'Operation details' });
			expect(inspector.textContent).toContain('[truncated]');
			expect(inspector.textContent).not.toContain('"complete"');
			const notice = inspector.querySelector('[data-workflow-output-cut-off]');
			if (complete) expect(notice).toBeNull();
			else expect(notice?.textContent).toBe('Output was cut off');
			rendered.unmount();
		}
	});

	it('marks simulation output and offers no chat or live controls', () => {
		const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), [
			pendingDecision('op-review-3', 3),
		]);
		const viewState = new WorkflowTraceViewState({ view: 'list', selectedId: 'op-review-3', camera: null });
		render(WorkflowTrace, { model, viewState, visible: true, traceId: 'trace-sim' });
		const inspector = screen.getByRole('region', { name: 'Operation details' });
		expect(inspector.textContent).toContain('Simulation');
		expect(inspector.textContent).toContain('Awaiting response');
		expect(screen.queryByRole('button', { name: 'Open chat' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Abandon run' })).toBeNull();
	});

	it('opens only confirmed live chats', async () => {
		const trace = reviewLoopTrace();
		trace[0] = {
			...trace[0],
			attempts: [
				{ number: 1, status: 'failed', chatId: 'sim:sim/1:1' },
				{ number: 2, status: 'completed', chatId: '1700000000000001' },
			],
		};
		const model = buildWorkflowTraceModel('live', trace, [], { runActive: true, runAbandonable: true });
		const viewState = new WorkflowTraceViewState({ view: 'list', selectedId: 'op-write', camera: null });
		const onOpenChat = vi.fn();
		render(WorkflowTrace, { model, viewState, visible: true, traceId: 'trace-live', onOpenChat });
		const buttons = screen.getAllByRole('button', { name: 'Open chat' });
		expect(buttons).toHaveLength(1);
		await fireEvent.click(buttons[0]);
		expect(onOpenChat).toHaveBeenCalledExactlyOnceWith('1700000000000001');
	});

	it('renders no graph, list or inspector while hidden', () => {
		const model = buildWorkflowTraceModel('simulation', reviewLoopTrace(), []);
		const viewState = new WorkflowTraceViewState({ view: 'graph', selectedId: 'op-write', camera: null });
		const rendered = render(WorkflowTrace, { model, viewState, visible: false, traceId: 'trace-hidden' });
		expect(rendered.container.querySelector('.svelte-flow')).toBeNull();
		expect(rendered.container.querySelector('[data-workflow-node]')).toBeNull();
		expect(rendered.container.querySelector('[data-workflow-inspector]')).toBeNull();
		expect(rendered.container.querySelector('[role="listbox"]')).toBeNull();
	});
});
