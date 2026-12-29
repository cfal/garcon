<script lang="ts">
	import { guardInteractOutside } from '$lib/components/ui/interact-outside-guard.js';
	import { cn, type WithoutChildrenOrChild } from '$lib/utils/cn.js';
	import DropdownMenuPortal from './dropdown-menu-portal.svelte';
	import { DropdownMenu as DropdownMenuPrimitive } from 'bits-ui';
	import type { ComponentProps } from 'svelte';
	import { getOptionalTransientLayers } from '$lib/context';
	import { getTransientLayerControl } from '../transient-layer-context';
	import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id';

	let {
		ref = $bindable(null),
		sideOffset = 4,
		portalProps,
		getFocusReturnTarget,
		usePointerBackdrop = false,
		preventScroll,
		strategy,
		class: className,
		onInteractOutside,
		...restProps
	}: DropdownMenuPrimitive.ContentProps & {
		portalProps?: WithoutChildrenOrChild<ComponentProps<typeof DropdownMenuPortal>>;
		getFocusReturnTarget?: () => HTMLElement | null;
		usePointerBackdrop?: boolean;
	} = $props();

	const handleInteractOutside = guardInteractOutside(() => ref, () => onInteractOutside);
	const blockWithBackdrop = $derived(usePointerBackdrop && !restProps.forceMount);
	const transientLayers = getOptionalTransientLayers();
	const layerControl = getTransientLayerControl();
	const layerId = allocateTransientLayerId('dropdown');
	const initialFocusReturnTarget =
		typeof document !== 'undefined' && document.activeElement instanceof HTMLElement
			? document.activeElement
			: null;

	$effect(() => {
		if (!transientLayers || !ref) return;
		return transientLayers.register({
			id: layerId,
			kind: 'menu',
			modality: 'nonmodal',
			isOpen: () => true,
			element: () => ref,
			onEscape: () => {
				layerControl.close();
				return true;
			},
			restoreFocus: () => (getFocusReturnTarget?.() ?? initialFocusReturnTarget)?.focus(),
		});
	});
</script>

<DropdownMenuPortal {...portalProps}>
	{#if blockWithBackdrop && ref}
		<div
			data-slot="dropdown-menu-backdrop"
			aria-hidden="true"
			class="pointer-events-auto fixed inset-0 z-50 touch-pinch-zoom"
		></div>
	{/if}
	<DropdownMenuPrimitive.Content
		bind:ref
		onInteractOutside={handleInteractOutside}
		data-slot="dropdown-menu-content"
		{sideOffset}
		preventScroll={blockWithBackdrop ? false : preventScroll}
		strategy={strategy ?? (blockWithBackdrop ? 'fixed' : undefined)}
		class={cn(
			'bg-popover text-popover-foreground data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 data-[side=bottom]:slide-in-from-top-2 data-[side=left]:slide-in-from-end-2 data-[side=right]:slide-in-from-start-2 data-[side=top]:slide-in-from-bottom-2 z-50 max-w-[calc(var(--app-width,100vw)-1rem)] max-h-(--bits-dropdown-menu-content-available-height) min-w-[8rem] origin-(--bits-dropdown-menu-content-transform-origin) overflow-x-hidden overflow-y-auto rounded-(--menu-radius) border p-(--menu-padding) shadow-(--menu-shadow) outline-none',
			className,
		)}
		{...restProps}
	/>
</DropdownMenuPortal>
