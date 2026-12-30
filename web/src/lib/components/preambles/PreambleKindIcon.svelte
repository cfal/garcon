<script lang="ts">
	import { onMount } from 'svelte';
	import Code from '@lucide/svelte/icons/code';
	import FileText from '@lucide/svelte/icons/file-text';
	import { getPreambles, hasPreambles } from '$lib/context';
	import { cn } from '$lib/utils/cn';
	import { preambleScriptKind } from './preamble-kind.js';

	let { id, class: className }: { id: string; class?: string } = $props();
	const catalog = hasPreambles() ? getPreambles() : null;
	const script = $derived(catalog?.snapshot ? preambleScriptKind(catalog.snapshot.preambles, id) : null);
	const Icon = $derived(script ? Code : FileText);

	onMount(() => {
		if (catalog?.status === 'idle') void catalog.loadInBackground();
	});
</script>

{#if script !== null}<Icon class={cn('size-3 shrink-0', className)} aria-hidden="true" />{/if}
