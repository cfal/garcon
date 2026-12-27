<script lang="ts">
	import type { Snippet } from 'svelte';
	import { attachProcessingPulse } from '$lib/chat/sessions/processing-pulse.js';
	import type { ChatMaxWidth } from '$lib/chat/conversation/preference-definitions.js';
	import {
		CHAT_DOCK_SHELL_BASE_CLASS,
		CHAT_MAX_WIDTH_COMPOSER_SPACING_CLASS,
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
		row?: HTMLDivElement;
		children: Snippet;
		onMeasure: (rect: DOMRectReadOnly) => void;
	}

	let {
		ownsComposer = true,
		chatMaxWidth,
		processing,
		reduceMotion,
		announcementsEnabled = true,
		busy = false,
		row = $bindable(),
		children,
		onMeasure,
	}: Props = $props();

	const shellClass = $derived(
		cn(
			CHAT_DOCK_SHELL_BASE_CLASS,
			CHAT_MAX_WIDTH_DOCK_SHELL_CLASS[chatMaxWidth],
			!ownsComposer && CHAT_MAX_WIDTH_COMPOSER_SPACING_CLASS[chatMaxWidth],
		),
	);
	const frameClass = $derived(chatDockFrameClass(chatMaxWidth));
</script>

<div class={shellClass} data-conversation-panel-status-dock data-chat-max-width={chatMaxWidth}>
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
						'pointer-events-auto flex items-center gap-[8px] border border-border px-2 pt-[6px] @[8rem]/tray:px-3 @[28rem]/tray:px-4',
						ownsComposer
							? 'min-h-[58px] rounded-t-2xl pb-[18px]'
							: 'min-h-[46px] rounded-2xl pb-[6px]',
						processing ? 'bg-chat-thinking' : 'bg-card',
					)}
					bind:contentRect={null, onMeasure}
					bind:this={row}
					data-composer-group="tray"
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
