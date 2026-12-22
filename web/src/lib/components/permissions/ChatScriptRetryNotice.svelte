<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';

	let {
		error,
		retrying = false,
		onRetry,
	}: {
		error: string;
		retrying?: boolean;
		onRetry?: () => void;
	} = $props();
</script>

<div
	class="mt-2 flex flex-wrap items-center gap-2 rounded-md border border-status-error/20 bg-status-error/10 p-2 text-xs text-status-error-foreground"
	role="alert"
	aria-busy={retrying}
>
	<span class="min-w-0 flex-1 wrap-anywhere">{error}</span>
	{#if onRetry}
		<button
			type="button"
			class="min-h-8 shrink-0 rounded px-2 font-medium text-foreground underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring aria-disabled:cursor-not-allowed aria-disabled:opacity-50"
			aria-disabled={retrying}
			onclick={() => {
				if (!retrying) onRetry();
			}}
		>
			{m.common_retry()}
		</button>
	{/if}
</div>
