<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';

	let {
		ratio,
		container,
		onchange,
	}: {
		ratio: number;
		container: HTMLElement | null;
		onchange: (ratio: number) => void;
	} = $props();
	let dragging = $state(false);

	function pointerdown(event: PointerEvent): void {
		if (event.button !== 0) return;
		event.preventDefault();
		dragging = true;
		(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
	}

	function pointermove(event: PointerEvent): void {
		if (!dragging || !container) return;
		const rect = container.getBoundingClientRect();
		if (rect.width <= 0) return;
		onchange((event.clientX - rect.left) / rect.width);
	}

	function release(event: PointerEvent): void {
		if (!dragging) return;
		dragging = false;
		const target = event.currentTarget as HTMLElement;
		if (target.hasPointerCapture(event.pointerId)) target.releasePointerCapture(event.pointerId);
	}

	function keydown(event: KeyboardEvent): void {
		if (event.key === 'ArrowLeft') {
			event.preventDefault();
			onchange(ratio - 0.05);
		} else if (event.key === 'ArrowRight') {
			event.preventDefault();
			onchange(ratio + 0.05);
		}
	}
</script>

<!-- The WAI-ARIA pane separator is focusable and resized with arrow keys. Covered by __tests__/WorkflowPaneResizer.test.ts. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div
	role="separator"
	tabindex="0"
	aria-orientation="vertical"
	aria-label={m.workflow_resize_panes()}
	aria-valuemin={20}
	aria-valuemax={80}
	aria-valuenow={Math.round(ratio * 100)}
	class="w-1.5 shrink-0 cursor-col-resize bg-border/60 hover:bg-ring/40 focus-visible:bg-ring focus-visible:outline-none"
	class:bg-ring={dragging}
	onpointerdown={pointerdown}
	onpointermove={pointermove}
	onpointerup={release}
	onpointercancel={release}
	onkeydown={keydown}
></div>
