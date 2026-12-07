<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import { getAppShell } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import SnippetsSection from './SnippetsSection.svelte';

	const appShell = getAppShell();

	function handleOpenChange(open: boolean): void {
		if (!open) appShell.closeSnippets();
	}
</script>

<Dialog.Root open={appShell.showSnippets} onOpenChange={handleOpenChange}>
	<Dialog.Content
		class="flex h-[var(--app-height,100dvh)] max-h-[var(--app-height,100dvh)] w-[var(--app-width,100%)] max-w-none flex-col gap-0 overflow-hidden rounded-none border-0 p-0 sm:h-[min(calc(var(--app-height,100dvh)*0.8),44rem)] sm:max-h-[calc(var(--app-height,100dvh)-2rem)] sm:w-[calc(var(--app-width,100%)-2rem)] sm:max-w-3xl sm:rounded-lg sm:border"
		showCloseButton={true}
	>
		<Dialog.Header class="shrink-0 border-b border-border px-5 py-4 sm:px-6">
			<Dialog.Title class="text-lg font-semibold">{m.snippets_title()}</Dialog.Title>
			<Dialog.Description>{m.snippets_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="min-h-0 flex-1 overflow-y-auto px-5 py-5 sm:px-6">
			<SnippetsSection active={appShell.showSnippets} />
		</div>
	</Dialog.Content>
</Dialog.Root>
