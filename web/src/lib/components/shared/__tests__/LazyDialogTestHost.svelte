<script lang="ts">
	import LazyDialog from '../LazyDialog.svelte';

	let {
		label,
		load,
		onClose,
	}: {
		label?: string;
		load: () => Promise<string>;
		onClose?: () => void;
	} = $props();
</script>

<LazyDialog {label} {load} {onClose}>
	{#snippet children(value)}
		<p>Dialog loaded {value}</p>
	{/snippet}
</LazyDialog>
