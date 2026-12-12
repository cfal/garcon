import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { buildWorkflowTraceModel } from '$lib/workflows/trace/workflow-trace-model.js';
import { WorkflowTraceViewState } from '$lib/workflows/trace/workflow-trace-view-state.svelte.js';
import { pendingDecision, reviewLoopTrace } from '$lib/workflows/__tests__/workflow-fixtures.js';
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
