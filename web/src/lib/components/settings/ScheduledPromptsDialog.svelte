<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import { gotoChat } from '$lib/chat/actions/chat-navigation.js';
	import { getAppShell } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import ScheduledPromptsSection from './ScheduledPromptsSection.svelte';
	import ScheduledPromptHeader from './ScheduledPromptHeader.svelte';
	import type { NewChatDialogSeed } from '$lib/chat/new-chat/new-chat-seed';

	const appShell = getAppShell();

	function handleOpenChange(open: boolean): void {
		if (!open) appShell.closeScheduledPrompts();
	}

	function openChat(chatId: string): void {
		appShell.closeScheduledPrompts();
		void gotoChat(chatId);
	}

	function openInNewChat(seed: NewChatDialogSeed): void {
		appShell.closeScheduledPrompts();
		appShell.openNewChatDialog(seed);
	}
</script>

<Dialog.Root open={appShell.showScheduledPrompts} onOpenChange={handleOpenChange}>
	<Dialog.Content
		class="flex h-[var(--app-height,100dvh)] max-h-[var(--app-height,100dvh)] w-[var(--app-width,100%)] max-w-none flex-col gap-0 overflow-hidden rounded-none border-0 p-0 sm:h-[min(calc(var(--app-height,100dvh)*0.8),44rem)] sm:max-h-[calc(var(--app-height,100dvh)-2rem)] sm:w-[calc(var(--app-width,100%)-2rem)] sm:max-w-3xl sm:rounded-lg sm:border"
		showCloseButton={false}
	>
		<ScheduledPromptHeader
			title={m.scheduled_prompts_title()}
			description={m.scheduled_prompts_description()}
			onClose={() => appShell.closeScheduledPrompts()}
		/>

		<div class="min-h-0 flex-1 overflow-y-auto px-4 py-4 sm:px-6 sm:py-5">
			<ScheduledPromptsSection
				active={appShell.showScheduledPrompts}
				focusPromptId={appShell.scheduledPromptFocusId}
				onOpenChat={openChat}
				onOpenInNewChat={openInNewChat}
				newChatRequestId={appShell.newChatDialogRequestId}
			/>
		</div>
	</Dialog.Content>
</Dialog.Root>
