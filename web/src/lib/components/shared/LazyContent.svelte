<script lang="ts" generics="T">
	import { untrack, type ComponentProps, type Snippet } from 'svelte';
	import * as m from '$lib/paraglide/messages.js';
	import SurfaceErrorState from '$lib/components/workspace/SurfaceErrorState.svelte';

	type ErrorActions = ComponentProps<typeof SurfaceErrorState>;

	let {
		load,
		onClose,
		closeDisabled = false,
		loading,
		error,
		children,
	}: {
		load: () => Promise<T>;
		onClose?: () => void;
		closeDisabled?: boolean;
		loading?: Snippet;
		error?: Snippet<[ErrorActions]>;
		children: Snippet<[T]>;
	} = $props();

	let attempt = $state(0);

	function retry(): void {
		attempt += 1;
	}

	function reload(): void {
		window.location.reload();
	}
</script>

{#snippet renderError(actions: ErrorActions)}
	{#if error}
		{@render error(actions)}
	{:else}
		<SurfaceErrorState {...actions} />
	{/if}
{/snippet}

<svelte:boundary>
	{#key attempt}
		{#await untrack(() => load())}
			{@render loading?.()}
		{:then component}
			{@render children(component)}
		{:catch}
			{@render renderError({
				message: m.lazy_content_load_failed(),
				onRetry: retry,
				onReload: reload,
				onClose,
				closeDisabled,
			})}
		{/await}
	{/key}
	{#snippet failed(cause, reset)}
		{@render renderError({
			message: cause instanceof Error ? cause.message : m.workspace_surface_render_failed(),
			onRetry: reset,
			onReload: reload,
			onClose,
			closeDisabled,
		})}
	{/snippet}
</svelte:boundary>
