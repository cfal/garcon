<script lang="ts">
	import type { SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
	import X from '@lucide/svelte/icons/x';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';

	let {
		frameBridge,
		message,
		onRetry,
		onReload,
		onClose,
		closeLabel = m.workspace_close_view(),
		closeDisabled = false,
	}: {
		frameBridge?: SurfaceFrameBridge;
		message: string;
		onRetry: () => void;
		onReload?: () => void;
		onClose?: () => void;
		closeLabel?: string;
		closeDisabled?: boolean;
	} = $props();

	let retryButton = $state<HTMLButtonElement | null>(null);

	$effect(() => frameBridge?.provideRenderer({
		attach: () => {},
		detach: () => {},
		focusPrimary: () => retryButton?.focus(),
	}));
</script>

<div class="grid h-full place-items-center px-6 text-center">
	<div class="max-w-sm text-sm text-status-error-foreground">
		<p>{message}</p>
		<div class="mt-3 flex flex-wrap items-center justify-center gap-2">
			<Button bind:ref={retryButton} variant="outline" size="sm" onclick={onRetry}>{m.common_retry()}</Button>
			{#if onReload}
				<Button variant="outline" size="sm" onclick={onReload}>
					{m.common_reload_application()}
				</Button>
			{/if}
			{#if onClose}
				<Button variant="outline" size="sm" onclick={onClose} disabled={closeDisabled}>
					<X class="h-3.5 w-3.5" />
					{closeLabel}
				</Button>
			{/if}
		</div>
	</div>
</div>
