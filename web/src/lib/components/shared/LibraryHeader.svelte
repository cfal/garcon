<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import { onMount, type Snippet } from 'svelte';
	let {
		backLabel,
		onBack,
		children,
	}: { backLabel: string; onBack: () => void; children: Snippet } = $props();
	let backButton: HTMLButtonElement;
	onMount(() => backButton.focus());
</script>

<Dialog.Header
	class="min-h-12 shrink-0 flex-row items-center gap-2 border-b py-2 ps-3 pe-12 sm:gap-4 sm:pe-20"
>
	<button
		bind:this={backButton}
		class="grid size-8 shrink-0 place-items-center rounded-md border hover:bg-muted"
		aria-label={backLabel}
		title={backLabel}
		onclick={onBack}><ArrowLeft class="size-4" /></button
	>
	{@render children()}
</Dialog.Header>
