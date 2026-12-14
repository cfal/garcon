<script lang="ts">
	import type { ConversationFeedPresentationPort } from '$lib/chat/transcript/conversation-feed-presentation-port.js';
	import type { ConversationViewportPort } from '$lib/chat/transcript/conversation-viewport-port.js';
	import type { ConversationMessageChatContext } from '$lib/chat/transcript/conversation-message-context.js';
	import type { LiveScriptPolicyTarget } from '$lib/chat/conversation/script-policy-session.svelte.js';

	let {
		chatContext,
		scriptPolicyTarget,
		scrollContainer = $bindable<HTMLDivElement | null>(null),
		announcementsEnabled = false,
		reserveComposerCapSpace = false,
		onLoadEarlier,
		onLoadLater,
		onForkChat,
		onViewportPortChange,
		onPresentationPortChange,
	}: {
		chatContext: ConversationMessageChatContext;
		scriptPolicyTarget?: LiveScriptPolicyTarget;
		scrollContainer?: HTMLDivElement | null;
		announcementsEnabled?: boolean;
		reserveComposerCapSpace?: boolean;
		onLoadEarlier?: () => void;
		onLoadLater?: () => void;
		onForkChat?: (ordinal?: number) => void;
		onViewportPortChange?: (port: ConversationViewportPort | null) => void;
		onPresentationPortChange?: (port: ConversationFeedPresentationPort | null) => void;
	} = $props();

	const presentation: ConversationFeedPresentationPort = {
		captureRestoreTarget: () => ({
			kind: 'row',
			transcriptViewId: 'view-1',
			ordinal: 1,
			viewportOffset: 12,
		}),
		closeTransients: () => {},
		prepareForHide: () => {},
	};
	const viewport: ConversationViewportPort = {
		isReady: () => true,
		isAtEnd: () => false,
		ownsScrollPosition: () => false,
		viewportPosition: () => null,
		scrollToStart: () => {},
		scrollToEnd: () => {},
		restoreInitialEnd: () => {},
		scrollBy: () => {},
		waitForLayout: async () => 'settled',
		measureViewportFill: async () => 'overflow',
		readViewportFill: () => 'overflow',
		onNextMeasurement: () => () => {},
		restoreHiddenReadingPosition: async () => 'restored',
		cancelPendingLayoutMutation: () => {},
		cancelForUserIntent: () => 'cancelled',
		setNativeScrollActivity: () => {},
		scrollToTarget: async () => 'completed',
	};

	$effect(() => {
		onViewportPortChange?.(viewport);
		return () => onViewportPortChange?.(null);
	});

	$effect(() => {
		onPresentationPortChange?.(presentation);
		return () => onPresentationPortChange?.(null);
	});
</script>

<div
	bind:this={scrollContainer}
	data-conversation-feed-stub
	data-chat-context={JSON.stringify(chatContext)}
	data-script-policy-target={JSON.stringify(scriptPolicyTarget)}
	data-announcements-enabled={announcementsEnabled}
	data-reserve-composer-cap-space={reserveComposerCapSpace}
>
	<button type="button" onclick={onLoadEarlier}>Load earlier</button>
	<button type="button" onclick={onLoadLater}>Load later</button>
	<button type="button" onclick={() => onForkChat?.(7)}>Fork</button>
	<button type="button" data-detach-feed onclick={() => onPresentationPortChange?.(null)}>
		Detach feed
	</button>
	<button
		type="button"
		data-replace-viewport
		onclick={() => onViewportPortChange?.({ ...viewport })}
	>
		Replace viewport
	</button>
</div>
