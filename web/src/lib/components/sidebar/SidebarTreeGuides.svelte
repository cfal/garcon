<script lang="ts">
	import {
		sidebarTreeInset,
		sidebarHeaderInset,
		type SidebarTreeRow,
	} from '$lib/sidebar/display/sidebar-virtual-chat-list';

	let {
		row,
		contentHeight,
		width,
	}: {
		row: SidebarTreeRow;
		contentHeight: number;
		width: number;
	} = $props();
	const guide = $derived(row.tree);
	const visibleContinuations = $derived.by(() => {
		const rails: { depth: number; left: number }[] = [];
		for (let rail = guide.continuations; rail; rail = rail.outer) {
			const left = sidebarTreeInset(row, rail.depth);
			if (left < width) rails.push({ depth: rail.depth, left });
		}
		return rails;
	});
	const junction = $derived(Math.round((contentHeight - 1) / 2));
	const parentRail = $derived(sidebarTreeInset(row, guide.parentDepth));
	const rowRail = $derived(sidebarTreeInset(row));
	const hasOutgoingRail = $derived(row.type !== 'chat' && !row.isCollapsed && rowRail < width);
	const armEnd = $derived(row.type === 'chat' ? rowRail - 4 : sidebarHeaderInset(row.depth) - 2);
</script>

<div
	aria-hidden="true"
	class="pointer-events-none absolute inset-0 z-10 overflow-hidden text-muted-foreground opacity-40"
	data-sidebar-tree-guides
>
	{#each visibleContinuations as { depth, left } (depth)}
		<span
			class="absolute top-0 bottom-0 w-px bg-current"
			style:left={`${left}px`}
			data-sidebar-tree-continuation={depth}
		></span>
	{/each}
	{#if parentRail < width}
		<span
			class="absolute top-0 w-px"
			class:bg-current={!guide.isLastChild}
			style:left={`${parentRail}px`}
			style:height={guide.isLastChild ? `${junction + 1}px` : '100%'}
			data-sidebar-tree-incoming={guide.isLastChild ? 'end' : 'tee'}
		>
			<span
				class={[
					'absolute top-0 left-0 border-b border-current',
					guide.isLastChild && 'rounded-bl-[5px] border-l',
				]}
				style:height={`${junction + 1}px`}
				style:width={`${armEnd - parentRail}px`}
				data-sidebar-tree-arm
			></span>
		</span>
		{#if hasOutgoingRail}
			<span
				class="absolute bottom-0 w-px bg-current"
				style:left={`${rowRail}px`}
				style:top={`${junction + 1}px`}
				data-sidebar-tree-outgoing
			></span>
		{/if}
	{/if}
</div>
