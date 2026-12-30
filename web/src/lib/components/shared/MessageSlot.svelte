<script lang="ts">
	import type { Snippet } from 'svelte';
	import { messageParts } from '$lib/i18n/message-parts';

	let { message, children }: { message: (slot: string) => string; children: Snippet } = $props();
	const parts = $derived(messageParts(message));
</script>

{parts[0]}{@render children()}{parts[1]}
