<script lang="ts">
	import LazyContent from '../LazyContent.svelte';

	let {
		load,
		onClose,
	}: {
		load: () => Promise<string>;
		onClose?: () => void;
	} = $props();
</script>

<LazyContent {load} {onClose}>
	{#snippet loading()}
		<p>Loading fixture</p>
	{/snippet}
	{#snippet children(value)}
		<p>Loaded {value}</p>
	{/snippet}
</LazyContent>
