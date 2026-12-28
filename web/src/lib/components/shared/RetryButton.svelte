<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { HTMLButtonAttributes } from 'svelte/elements';
	import * as m from '$lib/paraglide/messages.js';
	import { cn } from '$lib/utils/cn.js';
	import { RetryButtonState } from './retry-button-state.svelte.js';

	let {
		onRetry,
		retrying = false,
		resetKey,
		state: sharedState,
		label = m.common_retry(),
		retryingLabel = m.common_retrying(),
		class: className = '',
		...rest
	}: Omit<HTMLButtonAttributes, 'type' | 'onclick' | 'disabled' | 'class' | 'children'> & {
		onRetry: () => void;
		retrying?: boolean;
		resetKey?: unknown;
		state?: RetryButtonState;
		label?: string;
		retryingLabel?: string;
		class?: string;
	} = $props();

	let owned: RetryButtonState | undefined;
	const retryState = $derived(sharedState ?? (owned ??= new RetryButtonState()));
	const busy = $derived(retrying || retryState.coolingDown);
	$effect(() => retryState.sync(retrying, resetKey));
	onDestroy(() => owned?.destroy());
</script>

<button
	{...rest}
	type="button"
	class={cn(className, 'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring')}
	disabled={retryState.coolingDown}
	aria-busy={busy ? 'true' : undefined}
	onclick={() => retryState.trigger(onRetry)}
>
	{busy ? retryingLabel : label}
</button>
