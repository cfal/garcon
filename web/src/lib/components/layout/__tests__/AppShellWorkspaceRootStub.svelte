<script lang="ts">
	import { onMount } from 'svelte';
	import type { SearchResultNavigationPort } from '$lib/sidebar/search/search-result-navigation-controller.js';
	import type { ConversationCommands } from '$lib/app/conversation-commands.svelte.js';
	import { recordingPanelActions } from '$lib/chat/conversation/__tests__/recording-panel-actions.js';
	import { searchNavigationPort } from './app-shell-search-navigation-test-port.js';
	import { conversationTestPort } from './app-shell-conversation-test-port.js';
	import { getChatSessions, getConversationCommands, type WorkspaceChatActions } from '$lib/context';
	let {
		isMobile,
		onRegisterSearchNavigation,
		chatActions,
	}: {
		isMobile: boolean;
		onRegisterSearchNavigation?: (port: SearchResultNavigationPort) => () => void;
		chatActions: WorkspaceChatActions;
	} = $props();
	const sessions = getChatSessions();
	const conversationCommands = getConversationCommands();
	const firstChat = $derived(sessions.orderedChats[0]);
	$effect(() => onRegisterSearchNavigation?.(searchNavigationPort));
	onMount(() => {
		if (!conversationTestPort.attached) return;
		const detach = conversationCommands.attach({
			reload: (chatId) => {
				conversationTestPort.reloads.push(chatId);
				return Promise.resolve();
			},
			appendToDraft: () => 'appended',
			openUserMessageNavigator: () => {},
			panelActions: recordingPanelActions(() => {}),
		} satisfies ConversationCommands);
		conversationTestPort.detach = detach;
		return () => {
			conversationTestPort.detach = undefined;
			detach();
		};
	});
</script>

<div data-testid="workspace-root-stub" data-mobile={isMobile}>Workspace root</div>
{#if firstChat}
	<div data-conversation-panel data-conversation-panel-chat-id={firstChat.id}>
		<button data-chat-scroll-viewport>Transcript</button>
		<button onclick={() => firstChat && chatActions.requestParent(firstChat)}>Open parent picker</button>
		<button onclick={() => firstChat && chatActions.reload(firstChat)}>Reload first chat</button>
	</div>
{/if}
