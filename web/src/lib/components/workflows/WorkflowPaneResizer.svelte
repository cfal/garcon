<script lang="ts">
	import { onDestroy } from 'svelte';
	import {
		clampWorkflowSplitRatio,
		WORKFLOW_SPLIT_DEFAULT_RATIO,
		WORKFLOW_SPLIT_KEYBOARD_STEP,
		workflowSplitRatioAt,
		type WorkflowSplitBounds,
	} from './workflow-split-ratio.js';

	let {
		value,
		bounds,
		label,
		controls,
		container,
		onresize,
	}: {
		value: number;
		bounds: WorkflowSplitBounds;
		label: string;
		controls: string;
		container: HTMLElement | null;
		onresize: (ratio: number) => void;
	} = $props();
	let activePointer = $state<number | null>(null);

	function direction(element: HTMLElement): 'ltr' | 'rtl' {
		return getComputedStyle(element).direction === 'rtl' ? 'rtl' : 'ltr';
	}

	function resize(ratio: number): void {
		onresize(clampWorkflowSplitRatio(ratio, bounds));
	}

	function pointerdown(event: PointerEvent): void {
		if (event.button !== 0 || !event.isPrimary || activePointer !== null) return;
		event.preventDefault();
		activePointer = event.pointerId;
		(event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId);
	}

	function pointermove(event: PointerEvent): void {
		if (event.pointerId !== activePointer || !container) return;
		const rect = container.getBoundingClientRect();
		resize(workflowSplitRatioAt(event.clientX, rect, direction(container)));
	}

	function release(event: PointerEvent): void {
		if (event.pointerId !== activePointer) return;
		const target = event.currentTarget as HTMLElement;
		const pointerId = activePointer;
		activePointer = null;
		if (target.hasPointerCapture?.(pointerId)) target.releasePointerCapture(pointerId);
	}

	function keydown(event: KeyboardEvent): void {
		if (
			event.defaultPrevented ||
			event.isComposing ||
			event.altKey ||
			event.ctrlKey ||
			event.metaKey ||
			event.shiftKey
		)
			return;
		if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
		event.preventDefault();
		const rtl = direction(event.currentTarget as HTMLElement) === 'rtl' ? -1 : 1;
		resize(value + (event.key === 'ArrowRight' ? rtl : -rtl) * WORKFLOW_SPLIT_KEYBOARD_STEP);
	}

	function reset(): void {
		onresize(clampWorkflowSplitRatio(WORKFLOW_SPLIT_DEFAULT_RATIO, bounds));
	}

	onDestroy(() => {
		activePointer = null;
	});
</script>

<!-- The WAI-ARIA window splitter is focusable and resized by dragging, arrow keys or a double-click reset. Covered by __tests__/WorkflowPaneResizer.test.ts. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div
	role="separator"
	tabindex="0"
	aria-orientation="vertical"
	aria-label={label}
	aria-controls={controls}
	aria-valuemin={Math.round(bounds.min * 100)}
	aria-valuemax={Math.round(bounds.max * 100)}
	aria-valuenow={Math.round(value * 100)}
	class="splitter shrink-0 cursor-col-resize touch-none select-none"
	class:splitter-active={activePointer !== null}
	data-workflow-pane-resizer
	data-workflow-resizing={activePointer !== null}
	onpointerdown={pointerdown}
	onpointermove={pointermove}
	onpointerup={release}
	onpointercancel={release}
	onlostpointercapture={release}
	onkeydown={keydown}
	ondblclick={reset}
></div>

<style>
	.splitter {
		position: relative;
		z-index: 4;
		width: 1px;
		background: hsl(var(--border));
	}
	.splitter::before {
		content: '';
		position: absolute;
		inset: 0 -6px;
	}
	.splitter::after {
		content: '';
		position: absolute;
		top: calc(50% - 16px);
		left: -1px;
		width: 3px;
		height: 32px;
		border-radius: 3px;
		background: hsl(var(--muted-foreground) / 0.45);
	}
	.splitter:hover,
	.splitter:focus-visible,
	.splitter-active {
		outline: 1px solid hsl(var(--primary));
		background: hsl(var(--primary));
	}
	.splitter:hover::after,
	.splitter:focus-visible::after,
	.splitter-active::after {
		background: hsl(var(--primary));
	}
</style>
