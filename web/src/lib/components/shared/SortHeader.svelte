<script lang="ts">
	import ArrowUpDown from '@lucide/svelte/icons/arrow-up-down';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronUp from '@lucide/svelte/icons/chevron-up';
	import type { SortState } from '$lib/utils/list-sort';
	import * as m from '$lib/paraglide/messages.js';

	let {
		sortKey,
		label,
		sort = null,
		align = 'start',
		class: className = '',
		width = $bindable(),
		onToggle,
	}: {
		sortKey: string;
		label: string;
		sort?: SortState | null;
		align?: 'start' | 'end' | 'center';
		class?: string;
		width?: number;
		onToggle: (key: string) => void;
	} = $props();

	const direction = $derived(sort && sort.key === sortKey ? sort.direction : null);
	const alignClass = $derived(
		{ start: 'justify-start', end: 'justify-end', center: 'justify-center' }[align],
	);
	const ariaLabel = $derived.by(() => {
		const base = m.sort_by_column({ column: label });
		if (!direction) return base;
		return `${base} (${direction === 'asc' ? m.filetree_sort_ascending() : m.filetree_sort_descending()})`;
	});
</script>

{#snippet sortIcon()}
	{#if direction === 'asc'}
		<ChevronUp class="size-3.5 shrink-0" aria-hidden="true" />
	{:else if direction === 'desc'}
		<ChevronDown class="size-3.5 shrink-0" aria-hidden="true" />
	{:else}
		<ArrowUpDown
			class="size-3.5 shrink-0 opacity-0 transition-opacity group-hover/header:opacity-60 group-focus/header:opacity-100"
			aria-hidden="true"
		/>
	{/if}
{/snippet}

<span
	bind:clientWidth={width}
	class="-my-2 min-w-0 {className}"
	data-slot="sort-header"
	data-sort-key={sortKey}
>
	<button
		type="button"
		class={`group/header relative flex w-full min-w-0 items-center gap-1 rounded py-2 text-start hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset focus-visible:outline-none ${alignClass} ${direction ? 'text-foreground' : 'text-muted-foreground'}`}
		aria-label={ariaLabel}
		aria-pressed={direction !== null}
		onclick={() => onToggle(sortKey)}
	>
		{#if align === 'center'}
			<span class="relative min-w-0 max-w-full"
				><span class="block truncate">{label}</span><span
					class="pointer-events-none absolute top-1/2 left-full ml-0.5 -translate-y-1/2"
					>{@render sortIcon()}</span
				></span
			>
		{:else if align === 'end'}
			{@render sortIcon()}<span class="truncate">{label}</span>
		{:else}
			<span class="truncate">{label}</span>{@render sortIcon()}
		{/if}
	</button>
</span>
