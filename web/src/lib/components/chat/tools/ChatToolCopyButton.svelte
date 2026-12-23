<script lang="ts">
	import { onDestroy } from 'svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { ChatClipboardFeedback } from '../chat-clipboard-feedback.svelte.js';

	let { value }: { value: string } = $props();

	const clipboard = new ChatClipboardFeedback();
	onDestroy(() => clipboard.reset());
</script>

<button
	type="button"
	onclick={() => clipboard.copy(value)}
	class="opacity-100 transition-opacity [@media(hover:hover)_and_(pointer:fine)]:opacity-0 [@media(hover:hover)_and_(pointer:fine)]:group-hover:opacity-100 [@media(hover:hover)_and_(pointer:fine)]:group-focus-within:opacity-100 text-muted-foreground hover:text-foreground flex-shrink-0"
	title={m.chat_tool_display_copy_to_clipboard()}
	aria-label={m.chat_tool_display_copy_to_clipboard()}
>
	{#if clipboard.copied}
		<svg
			class="w-3 h-3 text-status-success-foreground"
			fill="none"
			stroke="currentColor"
			viewBox="0 0 24 24"
		>
			<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M5 13l4 4L19 7" />
		</svg>
	{:else}
		<svg class="w-3 h-3" fill="none" stroke="currentColor" viewBox="0 0 24 24">
			<path
				stroke-linecap="round"
				stroke-linejoin="round"
				stroke-width="2"
				d="M8 16H6a2 2 0 01-2-2V6a2 2 0 012-2h8a2 2 0 012 2v2m-6 12h8a2 2 0 002-2v-8a2 2 0 00-2-2h-8a2 2 0 00-2 2v8a2 2 0 002 2z"
			/>
		</svg>
	{/if}
</button>
