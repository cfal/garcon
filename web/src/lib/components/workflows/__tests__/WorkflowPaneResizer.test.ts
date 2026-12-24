import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
	WORKFLOW_SPLIT_DEFAULT_RATIO,
	WORKFLOW_SPLIT_MAX_RATIO,
	workflowSplitBounds,
} from '../workflow-split-ratio.js';
import WorkflowPaneResizer from '../WorkflowPaneResizer.svelte';

const LABEL = 'Resize graph and scenario';
const BOUNDS = { min: 0.3, max: 0.73 };

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

function renderSplitter(
	options: {
		value?: number;
		container?: HTMLElement | null;
		onresize?: (ratio: number) => void;
	} = {},
) {
	const onresize = options.onresize ?? vi.fn();
	const rendered = render(WorkflowPaneResizer, {
		value: options.value ?? 0.58,
		bounds: BOUNDS,
		label: LABEL,
		controls: 'graph-pane',
		container: options.container ?? null,
		onresize,
	});
	return { separator: screen.getByRole('separator', { name: LABEL }), onresize, rendered };
}

function containerRect(left: number, width: number): HTMLElement {
	const element = document.createElement('div');
	Object.defineProperty(element, 'getBoundingClientRect', {
		value: () => ({
			left,
			right: left + width,
			width,
			top: 0,
			bottom: 600,
			height: 600,
			x: left,
			y: 0,
			toJSON: () => ({}),
		}),
	});
	return element;
}

describe('WorkflowPaneResizer', () => {
	it('is a focusable window splitter that names, controls and measures the primary pane', () => {
		const { separator } = renderSplitter({ value: 0.58 });
		expect(separator.tabIndex).toBe(0);
		expect(separator.getAttribute('aria-orientation')).toBe('vertical');
		expect(separator.getAttribute('aria-controls')).toBe('graph-pane');
		expect(separator.getAttribute('aria-valuemin')).toBe('30');
		expect(separator.getAttribute('aria-valuemax')).toBe('73');
		expect(separator.getAttribute('aria-valuenow')).toBe('58');
	});

	it('resizes with the arrow keys in steps', async () => {
		const onresize = vi.fn();
		const { separator } = renderSplitter({ value: 0.5, onresize });
		await fireEvent.keyDown(separator, { key: 'ArrowLeft' });
		await fireEvent.keyDown(separator, { key: 'ArrowRight' });
		expect(onresize.mock.calls.map(([ratio]) => Math.round(ratio * 100))).toEqual([45, 55]);
	});

	it('clamps keyboard resizing to the reported bounds', async () => {
		const onresize = vi.fn();
		const { separator } = renderSplitter({ value: WORKFLOW_SPLIT_MAX_RATIO, onresize });
		expect(separator.getAttribute('aria-valuenow')).toBe('73');
		await fireEvent.keyDown(separator, { key: 'ArrowRight' });
		expect(onresize).toHaveBeenLastCalledWith(0.73);
	});

	it('ignores other keys and modified key events', async () => {
		const onresize = vi.fn();
		const { separator } = renderSplitter({ onresize });
		await fireEvent.keyDown(separator, { key: 'Home' });
		await fireEvent.keyDown(separator, { key: 'ArrowDown' });
		await fireEvent.keyDown(separator, { key: 'ArrowRight', ctrlKey: true });
		await fireEvent.keyDown(separator, { key: 'ArrowRight', altKey: true });
		expect(onresize).not.toHaveBeenCalled();
	});

	it('resets to the default ratio on a double-click', async () => {
		const onresize = vi.fn();
		const { separator } = renderSplitter({ value: 0.3, onresize });
		await fireEvent.dblClick(separator);
		expect(onresize).toHaveBeenCalledWith(WORKFLOW_SPLIT_DEFAULT_RATIO);
	});

	it('drags with a primary pointer and stops reporting after release', async () => {
		const onresize = vi.fn();
		const { separator } = renderSplitter({ container: containerRect(100, 1000), onresize });
		await fireEvent.pointerMove(separator, { pointerId: 1, clientX: 600 });
		expect(onresize).not.toHaveBeenCalled();
		await fireEvent.pointerDown(separator, {
			pointerId: 1,
			button: 0,
			isPrimary: true,
			clientX: 105,
		});
		expect(separator.dataset.workflowResizing).toBe('true');
		await fireEvent.pointerMove(separator, { pointerId: 2, clientX: 900 });
		expect(onresize).not.toHaveBeenCalled();
		await fireEvent.pointerMove(separator, { pointerId: 1, clientX: 600 });
		expect(onresize).toHaveBeenLastCalledWith(0.5);
		await fireEvent.pointerMove(separator, { pointerId: 1, clientX: 5000 });
		expect(onresize).toHaveBeenLastCalledWith(BOUNDS.max);
		await fireEvent.pointerUp(separator, { pointerId: 1 });
		expect(separator.dataset.workflowResizing).toBe('false');
		await fireEvent.pointerMove(separator, { pointerId: 1, clientX: 300 });
		expect(onresize).toHaveBeenCalledTimes(2);
	});

	it('ends a drag when the pointer is cancelled', async () => {
		const onresize = vi.fn();
		const { separator } = renderSplitter({ container: containerRect(0, 1000), onresize });
		await fireEvent.pointerDown(separator, { pointerId: 4, button: 0, isPrimary: true });
		await fireEvent.pointerMove(separator, { pointerId: 4, clientX: 250 });
		expect(onresize).toHaveBeenLastCalledWith(0.3);
		await fireEvent.pointerCancel(separator, { pointerId: 4 });
		await fireEvent.pointerMove(separator, { pointerId: 4, clientX: 700 });
		expect(onresize).toHaveBeenCalledTimes(1);
	});

	it('ignores drags started by a secondary pointer', async () => {
		const onresize = vi.fn();
		const { separator } = renderSplitter({ container: containerRect(0, 1000), onresize });
		await fireEvent.pointerDown(separator, { pointerId: 1, button: 2 });
		await fireEvent.pointerDown(separator, { pointerId: 1, button: 0, isPrimary: false });
		await fireEvent.pointerMove(separator, { pointerId: 1, clientX: 700 });
		expect(onresize).not.toHaveBeenCalled();
	});

	it('measures from the trailing edge in right-to-left layouts', async () => {
		const computedStyle = window.getComputedStyle.bind(window);
		vi.spyOn(window, 'getComputedStyle').mockImplementation(
			(element) =>
				new Proxy(computedStyle(element), {
					get(target, property) {
						return property === 'direction' ? 'rtl' : Reflect.get(target, property);
					},
				}) as CSSStyleDeclaration,
		);
		const onresize = vi.fn();
		const { separator } = renderSplitter({
			value: 0.5,
			container: containerRect(100, 1000),
			onresize,
		});
		await fireEvent.keyDown(separator, { key: 'ArrowRight' });
		expect(onresize).toHaveBeenLastCalledWith(0.45);
		await fireEvent.pointerDown(separator, { pointerId: 1, button: 0, isPrimary: true });
		await fireEvent.pointerMove(separator, { pointerId: 1, clientX: 600 });
		expect(onresize).toHaveBeenLastCalledWith(0.5);
	});

	it('keeps the reported bounds in step with the measured surface', () => {
		const bounds = workflowSplitBounds(600);
		render(WorkflowPaneResizer, {
			value: bounds.min,
			bounds,
			label: LABEL,
			controls: 'graph-pane',
			container: null,
			onresize: vi.fn(),
		});
		const separator = screen.getByRole('separator', { name: LABEL });
		expect(separator.getAttribute('aria-valuemin')).toBe(String(Math.round(bounds.min * 100)));
		expect(separator.getAttribute('aria-valuemax')).toBe(String(Math.round(bounds.max * 100)));
	});
});
