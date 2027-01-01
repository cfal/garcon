<script lang="ts" generics="T extends string">
	import Search from '@lucide/svelte/icons/search';
	import Segments from './Segments.svelte';
	let {
		query = $bindable(),
		filter = $bindable(),
		label,
		placeholder = label,
		options,
		compact = false,
	}: {
		query: string;
		filter: T;
		label: string;
		placeholder?: string;
		compact?: boolean;
		options: readonly { value: T; label: string; count?: number }[];
	} = $props();
	const name = $props.id();
</script>

<div
	class="flex shrink-0 flex-wrap items-center justify-between gap-3 border-b px-4 py-3 sm:px-5 sm:py-4"
>
	<label
		class="flex h-9 min-w-0 flex-[1_1_14rem] items-center gap-2 rounded-md border bg-background px-3 text-muted-foreground focus-within:ring-2 focus-within:ring-ring sm:max-w-md"
	>
		<Search class="size-4 shrink-0" /><input
			type="search"
			aria-label={label}
			class="min-w-0 flex-1 bg-transparent text-base text-foreground outline-none sm:pointer-fine:text-sm"
			{placeholder}
			bind:value={query}
		/>
	</label>
	<Segments {name} {label} {options} {compact} value={filter} onChange={(value) => (filter = value)} />
</div>
