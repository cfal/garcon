<script lang="ts">
	import { guardInteractOutside } from '$lib/components/ui/interact-outside-guard.js';
	import * as m from '$lib/paraglide/messages.js';
	import { Dialog as DialogPrimitive } from 'bits-ui';
	import DialogPortal from './dialog-portal.svelte';
	import XIcon from '@lucide/svelte/icons/x';
	import type { Snippet } from 'svelte';
	import DialogOverlay from './dialog-overlay.svelte';
	import { cn, type WithoutChildrenOrChild } from '$lib/utils/cn.js';
	import type { ComponentProps } from 'svelte';
	import { getOptionalTransientLayers } from '$lib/context';
	import { getDialogLayerControl } from './dialog-layer-context';
	import type {
		TransientLayerKind,
		TransientLayerModality,
	} from '$lib/workspace/transient-layers.svelte';
	import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id';

	let {
		ref = $bindable(null),
		class: className,
		layout = 'modal',
		portalProps,
		children,
		showCloseButton = true,
		transientKind = 'application-dialog',
		transientModality = 'main-inert',
		onInteractOutside,
		...restProps
	}: WithoutChildrenOrChild<DialogPrimitive.ContentProps> & {
		portalProps?: WithoutChildrenOrChild<ComponentProps<typeof DialogPortal>>;
		children: Snippet;
		layout?: 'modal' | 'phone-sheet' | 'sheet';
		showCloseButton?: boolean;
		transientKind?: TransientLayerKind;
		transientModality?: TransientLayerModality;
	} = $props();

	const transientLayers = getOptionalTransientLayers();
	const layerControl = getDialogLayerControl();
	const layerId = allocateTransientLayerId('dialog');

	$effect(() => {
		if (!transientLayers || !ref) return;
		return transientLayers.register({
			id: layerId,
			kind: transientKind,
			modality: transientModality,
			isOpen: () => layerControl.isOpen(),
			element: () => ref,
			onEscape: () => {
				layerControl.close();
				return true;
			},
			restoreFocus: () => {
				const active = document.activeElement;
				if (!active || active === document.body) {
					layerControl.focusReturnTarget()?.focus();
				}
			},
		});
	});
</script>

<DialogPortal {...portalProps}>
	<DialogOverlay />
	<DialogPrimitive.Content
		bind:ref
		onInteractOutside={(event) => guardInteractOutside(event, onInteractOutside)}
		data-slot="dialog-content"
		class={cn(
			'bg-(color:--dialog-surface) data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 fixed left-[var(--app-viewport-center-x,50%)] z-50 translate-x-[-50%] translate-y-[-50%] shadow-(--dialog-shadow) [animation-duration:200ms]',
			layout === 'sheet'
				? 'top-[var(--app-sheet-center-y,50%)] flex h-[var(--app-sheet-height,100dvh)] max-h-[var(--app-sheet-height,100dvh)] w-[var(--app-width,100%)] max-w-none flex-col gap-0 overflow-hidden rounded-none border-0 p-0'
				: 'top-[var(--app-viewport-center-y,50%)] grid max-h-[calc(var(--app-height,100dvh)-2rem)] w-[calc(var(--app-width,100%)-2rem)] max-w-[calc(var(--app-width,100%)-2rem)] gap-4 rounded-(--dialog-radius) border p-6 overflow-x-hidden sm:max-w-lg max-sm:[--app-viewport-center-y:var(--app-sheet-center-y)] max-sm:[--app-height:var(--app-modal-height)]',
			layout === 'phone-sheet' &&
				'w-[var(--app-width,100%)] max-w-none max-sm:h-[var(--app-sheet-height,100dvh)] max-sm:max-h-[var(--app-sheet-height,100dvh)] max-sm:rounded-none max-sm:border-0',
			className,
		)}
		{...restProps}
	>
		{@render children?.()}
		{#if showCloseButton}
			<DialogPrimitive.Close
				data-slot="dialog-close"
				aria-label={m.common_close()}
				class="ring-offset-background focus-visible:ring-ring absolute end-4 top-4 rounded-(--dialog-close-radius) opacity-70 transition-opacity hover:opacity-100 focus-visible:ring-2 focus-visible:ring-offset-2 focus-visible:outline-hidden disabled:pointer-events-none [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4"
			>
				<XIcon />
				<span class="ansi-glyph" aria-hidden="true">[x]</span>
				<span class="sr-only">{m.common_close()}</span>
			</DialogPrimitive.Close>
		{/if}
	</DialogPrimitive.Content>
</DialogPortal>
