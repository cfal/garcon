<script lang="ts">
	import type { Snippet } from 'svelte';
	import { attachProcessingPulse } from '$lib/chat/sessions/processing-pulse.js';
	import { cn } from '$lib/utils/cn';

	interface Props {
		ownsComposer?: boolean;
		tone?: 'idle' | 'processing';
		announcementsEnabled?: boolean;
		busy?: boolean;
		children: Snippet;
	}

	let {
		ownsComposer = true,
		tone = 'idle',
		announcementsEnabled = true,
		busy = false,
		children,
	}: Props = $props();
</script>

<div class={cn('relative z-10 @container/tray', ownsComposer && '-mb-[12px]')}>
	<div
		class={cn(
			'pointer-events-auto flex items-center gap-1.5 border border-border px-3 pt-[7px] @[28rem]/tray:gap-3 @[28rem]/tray:px-4',
			ownsComposer
				? 'min-h-[56px] rounded-t-2xl border-b-0 pb-[20px]'
				: 'min-h-[44px] rounded-2xl pb-[7px]',
			tone === 'processing' ? 'bg-chat-thinking' : 'bg-card',
		)}
		role={announcementsEnabled ? 'status' : undefined}
		aria-live={announcementsEnabled ? 'polite' : 'off'}
		aria-busy={busy}
		data-composer-status-bar={tone}
		data-slot={tone === 'processing' ? 'chat-processing-status' : 'chat-git-status'}
		{@attach tone === 'processing' ? attachProcessingPulse : undefined}
	>
		{@render children()}
	</div>
</div>
