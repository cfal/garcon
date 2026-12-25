<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import type GitRefreshToolbar from '../GitRefreshToolbar.svelte';

	let {
		onRefresh,
		refreshing,
	}: Pick<ComponentProps<typeof GitRefreshToolbar>, 'onRefresh' | 'refreshing'> = $props();
</script>

<button type="button" onclick={onRefresh} data-refreshing={refreshing}>Refresh</button>
