<script lang="ts">
	import type { Snippet } from 'svelte';
	import { ZoomViewer, type ZoomViewerOptions } from './zoom-viewer.svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import Maximize from '@lucide/svelte/icons/maximize';
	import X from '@lucide/svelte/icons/x';
	import ZoomIn from '@lucide/svelte/icons/zoom-in';
	import ZoomOut from '@lucide/svelte/icons/zoom-out';

	const props: ZoomViewerOptions & {
		title: string;
		description: string;
		viewportLabel: string;
		actions?: Snippet;
		children?: Snippet;
		classes?: { viewport: string; canvas: string; stage: string };
	} = $props();
	const viewer = new ZoomViewer(() => props);
	let failedSource = $state<string | null>(null);
	const failed = $derived(failedSource === props.source);

	$effect(() => {
		if (failedSource !== props.source) failedSource = null;
	});

	function handleError() {
		failedSource = props.source;
		viewer.cancelInteraction();
	}

	function handleLoad() {
		failedSource = null;
		viewer.refreshGeometry();
	}
</script>

<Dialog.Root open={props.open} onOpenChange={viewer.handleOpenChange}>
	<Dialog.Content
		class="max-sm:top-[var(--app-sheet-center-y,50%)] max-sm:max-h-[calc(var(--app-sheet-height,100dvh)-2rem)] flex h-[calc(var(--app-height,100dvh)-2rem)] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-none"
		showCloseButton={false}
		onkeydown={failed ? undefined : viewer.handleKeydown}
	>
		<header
			class="flex min-h-12 min-w-0 shrink-0 items-center gap-1 border-b border-border px-2 sm:gap-3 sm:px-4"
		>
			<Dialog.Title class="min-w-0 flex-1 truncate text-base">
				{props.title}
			</Dialog.Title>
			<Dialog.Description class="sr-only">
				{props.description}
			</Dialog.Description>
			<div class="flex shrink-0 items-center gap-0 sm:gap-1">
				{@render props.actions?.()}
				<Button
					variant="ghost"
					size="icon-sm"
					onclick={viewer.zoomOut}
					disabled={failed || !viewer.canZoomOut}
					title={m.image_zoom_out()}
					aria-label={m.image_zoom_out()}
				>
					<ZoomOut />
				</Button>
				<span
					class="w-12 text-center text-xs tabular-nums text-muted-foreground"
					aria-live="polite"
				>
					{viewer.zoomLabel}
				</span>
				<Button
					variant="ghost"
					size="icon-sm"
					onclick={viewer.zoomIn}
					disabled={failed || !viewer.canZoomIn}
					title={m.image_zoom_in()}
					aria-label={m.image_zoom_in()}
				>
					<ZoomIn />
				</Button>
				<Button
					variant="ghost"
					size="icon-sm"
					onclick={viewer.fitToWindow}
					disabled={failed}
					title={m.image_fit_to_window()}
					aria-label={m.image_fit_to_window()}
				>
					<Maximize />
				</Button>
				<Button
					variant="ghost"
					size="icon-sm"
					onclick={() => viewer.handleOpenChange(false)}
					title={m.image_close()}
					aria-label={m.image_close()}
				>
					<X />
				</Button>
			</div>
		</header>

		<!-- Overflow makes this region keyboard-scrollable. Follow-up: sveltejs/svelte#11885. -->
		<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
		<div
			bind:this={viewer.viewportElement}
			class:cursor-grabbing={viewer.dragging || viewer.pinching}
			class:cursor-grab={viewer.canPan && !viewer.dragging && !viewer.pinching}
			class={["zoom-viewer-viewport min-h-0 flex-1 touch-none select-none overflow-auto bg-muted/30 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring", props.classes?.viewport]}
			role="region"
			aria-label={props.viewportLabel}
			tabindex="0"
			onwheel={failed ? undefined : viewer.handleWheel}
			onpointerdown={failed ? undefined : viewer.handlePointerDown}
			onpointermove={viewer.handlePointerMove}
			onpointerup={viewer.stopDragging}
			onpointercancel={viewer.stopDragging}
			onlostpointercapture={viewer.handleLostPointerCapture}
		>
			{#if failed}
				<div role="alert" class="grid size-full place-items-center">{m.image_unable_to_load()}</div>
			{/if}
			<div
				hidden={failed}
				class={["zoom-viewer-canvas relative", props.classes?.canvas]}
				style:width={`${viewer.canvasWidth}px`}
				style:height={`${viewer.canvasHeight}px`}
			>
				<div
					bind:this={viewer.stageElement}
					class={["zoom-viewer-stage absolute", props.classes?.stage]}
					style:left={`${viewer.stageLeft}px`}
					style:top={`${viewer.stageTop}px`}
					style:width={`${viewer.stageWidth}px`}
					style:height={`${viewer.stageHeight}px`}
				>
					{#if props.children}
						{@render props.children()}
					{:else}
						<img
							src={props.source}
							alt={props.title}
							class="block size-full max-w-none"
							draggable="false"
							onerror={handleError}
							onload={handleLoad}
						/>
					{/if}
				</div>
			</div>
		</div>
	</Dialog.Content>
</Dialog.Root>

<style>
	.zoom-viewer-stage > :global(svg) {
		display: block;
		width: 100%;
		max-width: none !important;
		height: 100%;
	}
</style>
