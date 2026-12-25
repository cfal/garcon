<script lang="ts">
	import { onMount } from 'svelte';
	import { getConversationCommands } from '$lib/context';
	import type { ConversationCommands } from '$lib/app/conversation-commands.svelte.js';
	import { recordingPanelActions } from '$lib/chat/conversation/__tests__/recording-panel-actions.js';

	let {
		isVisible,
		isInteractive,
	}: {
		isVisible: boolean;
		isInteractive: boolean;
	} = $props();
	const conversationCommands = getConversationCommands();
	let navigatorOpenCount = $state(0);
	let draft = $state('');
	let panelAction = $state('');

	onMount(() =>
		conversationCommands.attach({
			openUserMessageNavigator: () => {
				navigatorOpenCount += 1;
			},
			appendToDraft: (block) => {
				draft = draft ? `${draft}\n\n${block}` : block;
				return 'appended';
			},
			panelActions: recordingPanelActions((action) => (panelAction = action)),
			reload: async () => {},
		} satisfies ConversationCommands),
	);
</script>

<div
	data-testid="chat-surface-stub"
	data-navigator-open-count={navigatorOpenCount}
	data-visible={isVisible}
		data-interactive={isInteractive}
	data-panel-action={panelAction}
>
	Chat surface
	<textarea aria-label="Chat focus target" bind:value={draft}></textarea>
</div>
