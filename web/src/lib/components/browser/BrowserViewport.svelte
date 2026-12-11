<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { Attachment } from 'svelte/attachments';
	import {
		canvasFrameRenderer,
		type BrowserPointerState,
		type BrowserViewerController,
	} from '$lib/browser/viewer/browser-viewer-controller.svelte.js';
	import type { ViewerBox } from '$lib/browser/viewer/browser-input-mapping.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		controller,
		label,
		children,
	}: {
		controller: BrowserViewerController;
		label: string;
		children?: Snippet;
	} = $props();

	let canvas = $state<HTMLCanvasElement | null>(null);
	let input = $state<HTMLTextAreaElement | null>(null);
	let composing = false;
	const uid = $props.id();
	const hintId = `browser-viewer-hint-${uid}`;

	function box(): ViewerBox {
		const rect = canvas?.getBoundingClientRect();
		return rect
			? { left: rect.left, top: rect.top, width: rect.width, height: rect.height }
			: { left: 0, top: 0, width: 0, height: 0 };
	}

	const attachCanvas: Attachment<HTMLCanvasElement> = (element) => {
		canvas = element;
		const detach = controller.attachRenderer(canvasFrameRenderer(element));
		return () => {
			detach();
			if (canvas === element) canvas = null;
		};
	};

	const observeSize: Attachment<HTMLElement> = (element) => {
		const observer = new ResizeObserver(([entry]) => {
			if (entry) controller.observeSurfaceSize(entry.contentRect.width, entry.contentRect.height);
		});
		observer.observe(element);
		return () => observer.disconnect();
	};

	const captureWheel: Attachment<HTMLCanvasElement> = (element) => {
		const handle = (event: WheelEvent) => {
			if (controller.wheel(event, box())) event.preventDefault();
		};
		element.addEventListener('wheel', handle, { passive: false });
		return () => element.removeEventListener('wheel', handle);
	};

	function pointer(event: PointerEvent): BrowserPointerState {
		return event;
	}

	function handlePointerDown(event: PointerEvent): void {
		input?.focus({ preventScroll: true });
		if (event.pointerType !== 'touch') canvas?.setPointerCapture(event.pointerId);
		controller.pointerDown(pointer(event), box());
	}

	function handlePointerUp(event: PointerEvent): void {
		controller.pointerUp(pointer(event), box());
		if (canvas?.hasPointerCapture(event.pointerId)) canvas.releasePointerCapture(event.pointerId);
	}

	function handleKeydown(event: KeyboardEvent): void {
		if (controller.keyDown(event)) event.preventDefault();
	}

	function handleKeyup(event: KeyboardEvent): void {
		if (controller.keyUp(event)) event.preventDefault();
	}

	function handleCompositionEnd(event: CompositionEvent): void {
		composing = false;
		if (event.data) controller.insertText(event.data);
		if (input) input.value = '';
	}

	function handlePaste(event: ClipboardEvent): void {
		const text = event.clipboardData?.getData('text/plain');
		if (!text) return;
		event.preventDefault();
		controller.insertText(text);
	}

	function handleInput(): void {
		if (!composing && input) input.value = '';
	}
</script>

<div
	class="relative min-h-0 flex-1 overflow-hidden bg-muted/30 has-[textarea:focus-visible]:ring-2 has-[textarea:focus-visible]:ring-ring has-[textarea:focus-visible]:ring-inset"
	{@attach observeSize}
>
	<canvas
		{@attach attachCanvas}
		{@attach captureWheel}
		class="block h-full w-full touch-none object-contain select-none"
		aria-hidden="true"
		onmousedown={(event) => event.preventDefault()}
		onpointerdown={handlePointerDown}
		onpointermove={(event) => controller.pointerMove(pointer(event), box())}
		onpointerup={handlePointerUp}
		onpointercancel={(event) => controller.pointerCancel(pointer(event))}
		oncontextmenu={(event) => event.preventDefault()}
	></canvas>
	<textarea
		bind:this={input}
		class="absolute top-0 left-0 h-px w-px resize-none overflow-hidden border-0 p-0 text-base opacity-0"
		aria-label={label}
		aria-describedby={hintId}
		autocomplete="off"
		autocapitalize="off"
		spellcheck="false"
		onkeydown={handleKeydown}
		onkeyup={handleKeyup}
		oncompositionstart={() => (composing = true)}
		oncompositionend={handleCompositionEnd}
		onpaste={handlePaste}
		oninput={handleInput}
		onblur={() => controller.releaseKeys()}></textarea>
	<span id={hintId} class="sr-only">{m.browser_viewer_input_hint()}</span>
	{@render children?.()}
</div>
