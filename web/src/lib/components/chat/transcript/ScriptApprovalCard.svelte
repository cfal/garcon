<script lang="ts" generics="Decision extends string">
	import GarconMark from '$lib/components/shared/GarconMark.svelte';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';
	import ChatEventCard from './rows/ChatEventCard.svelte';

	let {
		operation,
		details,
		decisions,
		disabled = false,
		error,
		onDecision,
	}: {
		operation: string;
		details: readonly string[];
		decisions: readonly { value: Decision; label: string; deny?: boolean }[];
		disabled?: boolean;
		error?: string;
		onDecision: (decision: Decision) => void;
	} = $props();
</script>

<ChatEventCard variant="warning" class="rounded-lg" compact>
	{#snippet header()}
		<div class="flex min-w-0 items-center gap-2">
			<GarconMark class="size-5 shrink-0" />
			<span class="text-sm font-medium">{m.script_approval_title()}</span>
		</div>
	{/snippet}
	{#snippet body()}
		<p class="wrap-anywhere text-sm font-medium">{operation}</p>
		{#if details.length}
			<ul class="mt-1 space-y-1 text-sm">
				{#each details as detail, index (index)}
					<li class="wrap-anywhere whitespace-pre-wrap">{detail}</li>
				{/each}
			</ul>
		{/if}
		{#if error}<p role="alert" class="mt-2 wrap-anywhere text-sm text-destructive">{error}</p>{/if}
	{/snippet}
	{#snippet footer()}
		<div class="flex flex-wrap gap-2">
			{#each decisions as decision (decision.value)}
				<Button
					type="button"
					size="sm"
					variant={decision.deny ? 'outline' : 'default'}
					class="min-h-9 max-w-full whitespace-normal"
					{disabled}
					onclick={() => {
						if (!disabled) onDecision(decision.value);
					}}
				>{decision.label}</Button>
			{/each}
		</div>
	{/snippet}
</ChatEventCard>
