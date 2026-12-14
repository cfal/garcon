<script lang="ts">
	import type { Snippet } from 'svelte';
	import { attachProcessingPulse } from '$lib/chat/sessions/processing-pulse.js';
	import type { ChatMaxWidth } from '$lib/stores/local-settings.svelte.js';
	import {
		CHAT_DOCK_SHELL_BASE_CLASS,
		CHAT_MAX_WIDTH_DOCK_SHELL_CLASS,
		chatDockFrameClass,
	} from '$lib/chat/conversation/chat-max-width.js';
	import { cn } from '$lib/utils/cn';

	interface Props {
		ownsComposer?: boolean;
		chatMaxWidth: ChatMaxWidth;
		processing: boolean;
		reduceMotion: boolean;
		announcementsEnabled?: boolean;
		busy?: boolean;
		children: Snippet;
	}

	let {
		ownsComposer = true,
		chatMaxWidth,
		processing,
		reduceMotion,
		announcementsEnabled = true,
		busy = false,
		children,
	}: Props = $props();

	const shellClass = $derived(
		cn(CHAT_DOCK_SHELL_BASE_CLASS, CHAT_MAX_WIDTH_DOCK_SHELL_CLASS[chatMaxWidth]),
	);
	const frameClass = $derived(chatDockFrameClass(chatMaxWidth));
</script>

<div class={shellClass} data-conversation-panel-status-dock>
	<div class={frameClass}>
		<div
			class={cn(
				'relative flow-root shrink-0',
				processing && 'composer-thinking-active',
				processing && reduceMotion && 'composer-reduce-motion',
			)}
			data-conversation-panel-status-anchor
		>
			<div class={cn('relative z-10 @container/tray', ownsComposer && '-mb-[12px]')}>
				<div
					class={cn(
						'pointer-events-auto flex items-center gap-1.5 border border-border px-3 pt-[7px] @[28rem]/tray:gap-3 @[28rem]/tray:px-4',
						ownsComposer
							? 'min-h-[56px] rounded-t-2xl border-b-0 pb-[20px]'
							: 'min-h-[44px] rounded-2xl pb-[7px]',
						processing ? 'bg-chat-thinking' : 'bg-card',
					)}
					role={announcementsEnabled ? 'status' : undefined}
					aria-live={announcementsEnabled ? 'polite' : 'off'}
					aria-busy={busy}
					data-composer-status-bar={processing ? 'processing' : 'idle'}
					data-slot={processing ? 'chat-processing-status' : 'chat-git-status'}
					{@attach processing ? attachProcessingPulse : undefined}
				>
					{@render children()}
				</div>
			</div>
		</div>
	</div>
</div>
