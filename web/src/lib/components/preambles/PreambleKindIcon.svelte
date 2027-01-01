<script lang="ts">
	import { onMount } from 'svelte';
	import Code from '@lucide/svelte/icons/code';
	import FileText from '@lucide/svelte/icons/file-text';
	import { getPreambles, hasPreambles } from '$lib/context';
	import { isScriptPreamble } from '$lib/preambles/preamble-filter.js';
	import { cn } from '$lib/utils/cn';
	import { preambleCatalogId } from '$shared/preambles';

	let { id, script, class: className }: { id: string; script?: boolean; class?: string } = $props();
	const catalog = hasPreambles() ? getPreambles() : null;
	const kind = $derived.by(() => {
		if (script !== undefined) return script;
		const baseId = preambleCatalogId(id);
		const found = catalog?.snapshot?.preambles.find((preamble) => preamble.id === baseId);
		return found ? isScriptPreamble(found) : null;
	});
	const Icon = $derived(kind ? Code : FileText);

	onMount(() => {
		if (script === undefined && catalog?.status === 'idle') void catalog.loadInBackground();
	});
</script>

{#if kind !== null}<Icon class={cn('size-3 shrink-0', className)} aria-hidden="true" />{/if}
