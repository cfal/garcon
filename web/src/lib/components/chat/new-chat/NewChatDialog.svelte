<script lang="ts">
	// Modal dialog wrapper for the new-chat form. Mounts at the AppShell
	// level so it overlays any active tab. Orchestrates draft creation
	// and navigation on submit.

	import * as Dialog from '$lib/components/ui/dialog';
	import { getAppShell, getChatSessions, getWorkspaceCoordinator } from '$lib/context';
	import type { ChatId } from '$shared/chat-id';
	import { gotoChat } from '$lib/chat/actions/chat-navigation.js';
	import type { NewChatConfig } from '$lib/chat/sessions/chat-session-types';
	import NewChatForm from './NewChatForm.svelte';

	const appShell = getAppShell();
	const workspace = getWorkspaceCoordinator();
	const sessions = getChatSessions();

	const open = $derived(appShell.newChatDialogOpen);

	function handleOpenChange(next: boolean) {
		if (!next) appShell.closeNewChatDialog();
	}

	function handleStartChat(config: NewChatConfig, chatId: ChatId) {
		sessions.createDraft({
			id: chatId,
			projectPath: config.projectPath,
			startup: {
				executorId: config.executorId,
				agentId: config.agentId,
				model: config.model,
				apiProviderId: config.apiProviderId ?? null,
				modelEndpointId: config.modelEndpointId ?? null,
				modelProtocol: config.modelProtocol ?? null,
				permissionMode: config.permissionMode,
				thinkingMode: config.thinkingMode,
				agentSettings: config.agentSettings,
				firstMessage: config.firstMessage,
				initialImages: config.initialImages,
				tags: config.tags,
				orderedPreambleIds: config.orderedPreambleIds,
			},
		});

		appShell.closeNewChatDialog();
		void workspace.focusChat();
		void gotoChat(chatId).finally(() => appShell.requestComposerFocus());
	}
</script>

<Dialog.Root {open} onOpenChange={handleOpenChange}>
	<Dialog.Content
		class="safe-viewport-dialog top-[var(--app-viewport-center-y,50%)] h-auto max-h-[calc(var(--app-height,100dvh)-1rem)] max-w-3xl overflow-x-hidden overflow-y-auto p-0 sm:max-h-[calc(var(--app-height,100dvh)-2rem)] sm:max-w-3xl"
		showCloseButton={false}
		onOpenAutoFocus={(e) => {
			// Prevent default auto-focus on the first input (project path),
			// which would immediately trigger the directory browser overlay.
			// The form focuses the textarea after its startup defaults load.
			e.preventDefault();
		}}
	>
		{#key appShell.newChatDialogRequestId}
			<NewChatForm
				seed={appShell.newChatDialogSeed}
				onStartChat={handleStartChat}
				onCancel={() => appShell.closeNewChatDialog()}
			/>
		{/key}
	</Dialog.Content>
</Dialog.Root>
