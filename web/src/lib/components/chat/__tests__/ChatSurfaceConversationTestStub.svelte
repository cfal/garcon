<script lang="ts">
	import { onMount } from 'svelte';
	import { getConversationCommands } from '$lib/context';
	import type { ConversationCommands } from '$lib/app/conversation-commands.svelte.js';
	import { recordingPanelActions } from '$lib/chat/conversation/__tests__/recording-panel-actions.js';
	import { conversationTestPort } from './chat-surface-conversation-test-port.js';

	let {
		reserveMobileToolbar,
		isVisible,
		onRegisterPrepareHide,
	}: {
		reserveMobileToolbar: boolean;
		isVisible: boolean;
		onRegisterPrepareHide?: (prepare: (() => void) | null) => void;
	} = $props();

	let prepareHideCount = $state(0);
	const conversationCommands = getConversationCommands();
	$effect(() => {
		onRegisterPrepareHide?.(() => {
			prepareHideCount += 1;
		});
		return () => onRegisterPrepareHide?.(null);
	});

	onMount(() => {
		if (!conversationTestPort.attached) return;
		const detach = conversationCommands.attach({
			openUserMessageNavigator: () => {
				conversationTestPort.openNavigator();
			},
			panelActions: {
				...recordingPanelActions(() => {}),
				freshSessionAction: (chatId) => () => {
					conversationTestPort.freshSessionChatIds.push(chatId);
				},
			},
			appendToDraft: () => 'appended',
			reload: async () => {},
		} satisfies ConversationCommands);
		conversationTestPort.detach = detach;
		return () => {
			conversationTestPort.detach = undefined;
			detach();
		};
	});
</script>

<div
	data-testid="conversation-workspace-stub"
	data-reserve-mobile-toolbar={reserveMobileToolbar}
	data-visible={isVisible}
	data-prepare-hide-count={prepareHideCount}
></div>
