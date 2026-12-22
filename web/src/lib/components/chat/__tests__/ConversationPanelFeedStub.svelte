<script module lang="ts">
	interface FeedActionCapture {
		onForkChat?: (ordinal?: number) => void;
		onClearBefore?: (ordinal: number) => void;
		onAppendToDraft?: (block: string) => void;
		onGenerateTitleFromMessage?: (message: string, ordinal?: number) => void | Promise<void>;
	}
	export const feedActionCapture: { current: FeedActionCapture | null } = { current: null };
</script>

<script lang="ts">
	import type { ConversationFeedPresentationPort } from '$lib/chat/transcript/conversation-feed-presentation-port.js';
	import type { ConversationViewportPort } from '$lib/chat/transcript/conversation-viewport-port.js';
	import type { ConversationMessageChatContext } from '$lib/chat/transcript/conversation-message-context.js';
	import type { LiveScriptPolicyTarget } from '$lib/chat/conversation/script-policy-session.svelte.js';

	let {
		chatContext,
		agentId,
		scriptPolicyTarget,
		scrollContainer = $bindable<HTMLDivElement | null>(null),
		announcementsEnabled = false,
		onLoadEarlier,
		onLoadLater,
		onForkChat,
		onClearBefore,
		onAppendToDraft,
		onGenerateTitleFromMessage,
		onViewportPortChange,
		onPresentationPortChange,
	}: {
		chatContext: ConversationMessageChatContext;
		agentId: string;
		scriptPolicyTarget?: LiveScriptPolicyTarget;
		scrollContainer?: HTMLDivElement | null;
		announcementsEnabled?: boolean;
		onLoadEarlier?: () => void;
		onLoadLater?: () => void;
		onForkChat?: (ordinal?: number) => void;
		onClearBefore?: (ordinal: number) => void;
		onAppendToDraft?: (block: string) => void;
		onGenerateTitleFromMessage?: (message: string, ordinal?: number) => void | Promise<void>;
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
		feedActionCapture.current = {
			onForkChat,
			onClearBefore,
			onAppendToDraft,
			onGenerateTitleFromMessage,
		};
	});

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
	data-agent-id={agentId}
	data-script-policy-target={JSON.stringify(scriptPolicyTarget)}
	data-announcements-enabled={announcementsEnabled}
>
	<button type="button" onclick={onLoadEarlier}>Load earlier</button>
	<button type="button" onclick={onLoadLater}>Load later</button>
	<button type="button" disabled={!onForkChat} onclick={() => onForkChat?.(7)}>Fork</button>
	<button type="button" disabled={!onClearBefore} onclick={() => onClearBefore?.(7)}>Clear before</button>
	<button type="button" disabled={!onAppendToDraft} onclick={() => onAppendToDraft?.('Quoted text')}>Append draft</button>
	<button type="button" disabled={!onGenerateTitleFromMessage} onclick={() => onGenerateTitleFromMessage?.('Title text', 7)}>Generate title</button>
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
