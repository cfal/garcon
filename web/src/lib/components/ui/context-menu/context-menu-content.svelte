<script lang="ts">
	import { guardInteractOutside } from '$lib/components/ui/interact-outside-guard.js';
	import { ContextMenu as ContextMenuPrimitive } from 'bits-ui';
	import { cn } from '$lib/utils/cn.js';
	import ContextMenuPortal from './context-menu-portal.svelte';
	import type { ComponentProps } from 'svelte';
	import type { WithoutChildrenOrChild } from '$lib/utils/cn.js';
	import { getOptionalTransientLayers } from '$lib/context';
	import { getTransientLayerControl } from '../transient-layer-context';
	import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id';

	let {
		ref = $bindable(null),
		portalProps,
		class: className,
		onInteractOutside,
		...restProps
	}: ContextMenuPrimitive.ContentProps & {
		portalProps?: WithoutChildrenOrChild<ComponentProps<typeof ContextMenuPortal>>;
	} = $props();

	const handleInteractOutside = guardInteractOutside(() => ref, () => onInteractOutside);
	const transientLayers = getOptionalTransientLayers();
	const layerControl = getTransientLayerControl();
	const layerId = allocateTransientLayerId('context-menu');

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
			restoreFocus: () => undefined,
		});
	});
</script>

<ContextMenuPortal {...portalProps}>
	<ContextMenuPrimitive.Content
		bind:ref
		onInteractOutside={handleInteractOutside}
		data-slot="context-menu-content"
		class={cn(
			'bg-popover text-popover-foreground data-[state=open]:animate-in data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:fade-in-0 data-[state=closed]:zoom-out-95 data-[state=open]:zoom-in-95 data-[side=bottom]:slide-in-from-top-2 data-[side=left]:slide-in-from-end-2 data-[side=right]:slide-in-from-start-2 data-[side=top]:slide-in-from-bottom-2 z-50 max-h-(--bits-context-menu-content-available-height) min-w-[8rem] origin-(--bits-context-menu-content-transform-origin) overflow-x-hidden overflow-y-auto rounded-(--menu-radius) border p-(--menu-padding) shadow-(--menu-shadow)',
			className,
		)}
		{...restProps}
	/>
</ContextMenuPortal>
