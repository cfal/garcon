<script lang="ts">
	import type { Snippet } from 'svelte';
	import { ScrollArea } from '$lib/components/ui/scroll-area';
	let {
		columns,
		head,
		bodySlot,
		children,
	}: { columns: string; head: Snippet; bodySlot?: string; children: Snippet } = $props();
</script>

<div class="@container/library flex min-h-0 flex-1 flex-col">
	<div class={['library-table flex min-h-0 flex-1 flex-col', columns]}>
		<div
			class="row shrink-0 border-b bg-muted/30 px-4 py-2 text-xs font-medium text-muted-foreground sm:px-5"
		>
			{@render head()}
		</div>
		<ScrollArea
			class="min-h-0 flex-1 overflow-hidden"
			scrollbarYClasses="w-1.5"
			viewportAttributes={bodySlot ? { 'data-table-body': bodySlot } : {}}
		>
			{@render children()}
		</ScrollArea>
	</div>
</div>

<style>
	.library-table :global(.row) {
		display: grid;
		align-items: center;
		grid-template-columns: var(--columns);
		column-gap: 0.75rem;
	}
	@media (width < 40rem) {
		.library-table :global(.row) {
			column-gap: 0.5rem;
		}
	}
</style>
