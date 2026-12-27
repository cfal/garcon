<script lang="ts">
	import { onDestroy } from 'svelte';
	import { RetryButtonState } from '$lib/components/shared/retry-button-state.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		title,
		detail,
		subject,
		onRetry,
		retrying = false,
		action,
	}: {
		title: string;
		detail: string;
		subject?: string;
		retrying?: boolean;
		onRetry?: () => void;
		action?: { label: string; onClick: () => void };
	} = $props();

	const retryState = new RetryButtonState();
	const busy = $derived(retrying || retryState.coolingDown);
	$effect(() => retryState.sync(retrying));
	onDestroy(() => retryState.destroy());
</script>

<div class="mx-auto max-w-md text-center" role="status">
	<p class="font-medium text-foreground">{title}</p>
	<p class="mt-1 break-words text-sm text-muted-foreground">{detail}</p>
	{#if subject}
		<p class="mt-1 break-all text-xs text-muted-foreground">{subject}</p>
	{/if}
	{#if onRetry || action}
		<div class="mt-3 flex justify-center gap-2">
			{#if onRetry}
				<button
					type="button"
					class="rounded-md border border-border px-3 py-1.5 text-sm text-foreground hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
					aria-busy={busy ? 'true' : undefined}
					disabled={retryState.coolingDown}
					onclick={() => onRetry && retryState.trigger(onRetry)}
				>
					{busy ? m.common_retrying() : m.common_retry()}
				</button>
			{/if}
			{#if action}
				<button
					type="button"
					class="rounded-md bg-primary px-3 py-1.5 text-sm text-primary-foreground hover:bg-primary/90 focus-visible:ring-2 focus-visible:ring-ring"
					onclick={action.onClick}
				>
					{action.label}
				</button>
			{/if}
		</div>
	{/if}
</div>
