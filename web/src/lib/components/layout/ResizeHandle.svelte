<script lang="ts">
	import { onDestroy } from 'svelte';
	import { cn } from '$lib/utils/cn';
	import * as m from '$lib/paraglide/messages.js';
	import type { DesktopLayoutEdge } from '$lib/layout/desktop-layout.js';

	interface ResizeHandleProps {
		width: number;
		edge?: DesktopLayoutEdge;
		onPreview: (width: number | null) => void;
		onCommit: (width: number) => void;
	}

	let { width, edge = 'end', onPreview, onCommit }: ResizeHandleProps = $props();

	let isDragging = $state(false);
	let cancelDrag: (() => void) | undefined;

	const MIN_WIDTH = 240;
	const MAX_WIDTH = 560;
	const KEYBOARD_STEP = 24;

	function clampWidth(value: number): number {
		return Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, value));
	}

	function resizeDirection(target: HTMLElement): number {
		return (getComputedStyle(target).direction === 'rtl' ? -1 : 1) * (edge === 'start' ? -1 : 1);
	}

	function handlePointerDown(e: PointerEvent) {
		if (e.button !== 0 || !e.isPrimary || cancelDrag) return;
		e.preventDefault();
		isDragging = true;
		const startX = e.clientX;
		const startWidth = width;
		const target = e.currentTarget as HTMLElement;
		const direction = resizeDirection(target);
		try {
			target.setPointerCapture?.(e.pointerId);
		} catch {}
		const previousUserSelect = document.body.style.userSelect;
		const previousWebkitUserSelect = document.body.style.getPropertyValue('-webkit-user-select');
		const previousCursor = document.body.style.cursor;
		document.body.style.userSelect = 'none';
		document.body.style.setProperty('-webkit-user-select', 'none');
		document.body.style.cursor = 'col-resize';
		let preview = startWidth;
		const controller = new AbortController();
		const { signal } = controller;

		function handlePointerMove(ev: PointerEvent) {
			if (ev.pointerId !== e.pointerId) return;
			ev.preventDefault();
			const next = clampWidth(startWidth + (ev.clientX - startX) * direction);
			if (next === preview) return;
			preview = next;
			onPreview(preview);
		}

		function finish(commit: boolean) {
			cancelDrag = undefined;
			isDragging = false;
			controller.abort();
			document.body.style.userSelect = previousUserSelect;
			document.body.style.setProperty('-webkit-user-select', previousWebkitUserSelect);
			document.body.style.cursor = previousCursor;
			try {
				if (target.hasPointerCapture?.(e.pointerId)) target.releasePointerCapture(e.pointerId);
			} catch {}
			if (commit && preview !== startWidth) onCommit(preview);
			onPreview(null);
		}

		function handlePointerUp(ev: PointerEvent) {
			if (ev.pointerId === e.pointerId) finish(true);
		}

		function handlePointerCancel(ev: PointerEvent) {
			if (ev.pointerId === e.pointerId) finish(false);
		}

		function handleWindowBlur() {
			finish(false);
		}

		function handleVisibilityChange() {
			if (document.hidden) finish(false);
		}

		cancelDrag = () => finish(false);
		document.addEventListener('pointermove', handlePointerMove, { signal });
		document.addEventListener('pointerup', handlePointerUp, { capture: true, signal });
		document.addEventListener('pointercancel', handlePointerCancel, { capture: true, signal });
		window.addEventListener('blur', handleWindowBlur, { signal });
		document.addEventListener('visibilitychange', handleVisibilityChange, { signal });
	}

	function handleKeyDown(e: KeyboardEvent) {
		if (e.defaultPrevented || e.isComposing || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey)
			return;
		if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
		e.preventDefault();
		if (cancelDrag) return;
		const direction = resizeDirection(e.currentTarget as HTMLElement);
		const next = clampWidth(width + (e.key === 'ArrowRight' ? 1 : -1) * KEYBOARD_STEP * direction);
		if (next !== width) onCommit(next);
	}

	onDestroy(() => cancelDrag?.());

	let indicatorClass = $derived(
		cn(
			'absolute inset-y-0 transition-colors duration-150 any-pointer-coarse:inset-x-0 any-pointer-coarse:mx-auto',
			edge === 'start' ? 'start-0' : 'end-0',
			isDragging ? 'w-1 rounded-full bg-primary/30' : 'w-px group-hover:bg-primary/20',
		),
	);
</script>

<div
	class={cn(
		'pointer-events-none absolute inset-y-0 z-50 w-0',
		edge === 'start' ? 'start-0' : 'end-0',
	)}
>
	<!-- The focusable WAI-ARIA separator supports arrow-key resize. Covered by __tests__/ResizeHandle.test.ts. -->
	<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
	<div
		class={cn(
			'absolute inset-y-0 w-2 any-pointer-coarse:top-10 any-pointer-coarse:w-6 cursor-col-resize group select-none touch-none pointer-events-auto outline-none focus-visible:ring-2 focus-visible:ring-ring',
			edge === 'start' ? 'start-0 any-pointer-coarse:-start-3' : 'end-0 any-pointer-coarse:-end-3',
		)}
		onpointerdown={handlePointerDown}
		onkeydown={handleKeyDown}
		role="separator"
		data-layout-resizer
		aria-orientation="vertical"
		aria-label={m.layout_resize_sidebar()}
		aria-valuemin={MIN_WIDTH}
		aria-valuemax={MAX_WIDTH}
		aria-valuenow={width}
		tabindex="0"
	>
		<div class={indicatorClass}></div>
	</div>
</div>
