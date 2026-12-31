<script lang="ts">
	import type { Snippet } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';
	import Maximize from '@lucide/svelte/icons/maximize-2';
	import Minimize from '@lucide/svelte/icons/minimize-2';
	let { children, focusContent = false }: { children: Snippet; focusContent?: boolean } = $props();
	let maximized = $state(false);
	let content = $state<HTMLElement | null>(null);
</script>

<Dialog.Content
	bind:ref={content}
	onOpenAutoFocus={(event) => {
		if (focusContent) {
			event.preventDefault();
			content?.focus();
		}
	}}
	transientKind="file-dialog"
	layout={maximized ? 'sheet' : 'modal'}
	class={[
		'[&>[data-slot=dialog-close]]:size-11 [&>[data-slot=dialog-close]]:top-0.5 [&>[data-slot=dialog-close]]:end-0.5 [&>[data-slot=dialog-close]]:grid [&>[data-slot=dialog-close]]:place-items-center',
		!maximized &&
			'flex flex-col gap-0 overflow-hidden p-0 max-sm:h-[var(--app-height,100dvh)] max-sm:max-h-[var(--app-height,100dvh)] max-sm:w-[var(--app-width,100%)] max-sm:max-w-full max-sm:rounded-none h-[calc(var(--app-height,100dvh)*0.86)] sm:w-[var(--app-width,100%)] sm:max-w-[min(calc(var(--app-width,100vw)*0.94),76rem)]',
	]}
>
	{@render children()}
	<button
		type="button"
		class="absolute end-12 top-4 hidden sm:block"
		aria-label={maximized ? m.file_session_restore_dialog() : m.file_session_maximize_dialog()}
		onclick={() => (maximized = !maximized)}
	>
		{#if maximized}<Minimize class="size-4" />{:else}<Maximize class="size-4" />{/if}
	</button>
</Dialog.Content>
