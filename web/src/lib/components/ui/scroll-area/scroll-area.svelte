<script lang="ts">
	import { isIosWebKit } from '$lib/layout/apple-touch-webkit.js';
	import type { Snippet } from 'svelte';
	import { ScrollArea as ScrollAreaPrimitive } from 'bits-ui';
	import Scrollbar from './scroll-area-scrollbar.svelte';
	import { cn, type WithoutChild } from '$lib/utils/cn.js';

	let {
		ref = $bindable(null),
		viewportRef = $bindable(null),
		class: className,
		orientation = 'vertical',
		scrollbarXClasses = '',
		scrollbarYClasses = '',
		viewportAttributes = {},
		overlay,
		children,
		type, scrollHideDelay, dir,
		...restProps
	}: WithoutChild<ScrollAreaPrimitive.RootProps> & {
		orientation?: 'vertical' | 'horizontal' | 'both' | undefined;
		scrollbarXClasses?: string | undefined;
		scrollbarYClasses?: string | undefined;
		viewportAttributes?: Omit<
			ScrollAreaPrimitive.ViewportProps,
			'child' | 'children' | 'class' | 'ref'
		>;
		viewportRef?: HTMLElement | null;
		overlay?: Snippet;
	} = $props();
	const viewportClass = 'ring-ring/10 dark:ring-ring/20 dark:outline-ring/40 outline-ring/50 size-full rounded-[inherit] transition-[color,box-shadow] focus-visible:ring-4 focus-visible:outline-1';
	const containment = $derived(orientation === 'both' ? 'overscroll-contain'
		: orientation === 'horizontal' ? 'overscroll-x-contain' : 'overscroll-y-contain');
</script>

{#if isIosWebKit()}
	<div bind:this={ref} data-slot="scroll-area" class={cn('relative overflow-hidden', className)} {...restProps}>
		<div
			{...viewportAttributes}
			bind:this={viewportRef}
			data-scroll-area-viewport
			data-slot="scroll-area-viewport"
			class={cn(viewportClass, containment, orientation === 'both' ? 'overflow-auto'
				: orientation === 'horizontal' ? 'overflow-x-auto overflow-y-hidden' : 'overflow-y-auto overflow-x-hidden')}
		>
			{@render children?.()}
		</div>
		{@render overlay?.()}
	</div>
{:else}
	<ScrollAreaPrimitive.Root
		bind:ref
		{type} {scrollHideDelay} {dir}
		data-slot="scroll-area"
		class={cn('relative', className)}
		{...restProps}
	>
		<ScrollAreaPrimitive.Viewport
			{...viewportAttributes}
			bind:ref={viewportRef}
			data-slot="scroll-area-viewport"
			class={cn(viewportClass, containment)}
		>
			{@render children?.()}
		</ScrollAreaPrimitive.Viewport>
		{@render overlay?.()}
		{#if orientation === 'vertical' || orientation === 'both'}
			<Scrollbar orientation="vertical" class={scrollbarYClasses} />
		{/if}
		{#if orientation === 'horizontal' || orientation === 'both'}
			<Scrollbar orientation="horizontal" class={scrollbarXClasses} />
		{/if}
		<ScrollAreaPrimitive.Corner />
	</ScrollAreaPrimitive.Root>
{/if}
