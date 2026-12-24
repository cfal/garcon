<script lang="ts">
	import Pin from '@lucide/svelte/icons/pin';
	import Archive from '@lucide/svelte/icons/archive';
	import { cn } from '$lib/utils/cn';
	import * as m from '$lib/paraglide/messages.js';
	let { isPinned }: { isPinned: boolean } = $props();
</script>

<span
	class={cn(
		'relative flex h-4 w-4 shrink-0 items-center justify-center rounded-full border',
		isPinned
			? 'border-sidebar-badge-pinned-border bg-sidebar-badge-pinned-bg'
			: 'border-sidebar-badge-archived-border bg-sidebar-badge-archived-bg',
	)}
	data-slot="sidebar-chat-state-badge"
>
	{#if isPinned}
		<Pin class="size-2.5 text-sidebar-badge-pinned-foreground" />
	{:else}
		<Archive class="size-2.5 text-sidebar-badge-archived-foreground" />
	{/if}
	<span class="sr-only">
		{isPinned ? m.sidebar_chat_pinned_status() : m.sidebar_chat_archived_status()}
	</span>
</span>
