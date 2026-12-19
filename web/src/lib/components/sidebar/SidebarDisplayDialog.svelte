<script lang="ts">
	import { tick } from 'svelte';
	import { getAppShell, getLocalSettings } from '$lib/context';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import SidebarDisplayFields, { type SidebarSection } from './SidebarDisplayFields.svelte';
	import {
		defaultSidebarDisplayPreferences,
		pickSidebarDisplayPreferences,
	} from '$lib/sidebar/display/sidebar-display-options';
	import * as m from '$lib/paraglide/messages.js';
	let {
		onClose,
		returnFocus,
		initialSection,
	}: {
		onClose: () => void;
		returnFocus?: () => void;
		initialSection?: SidebarSection | null;
	} = $props();
	const appShell = getAppShell();
	function close(): void {
		onClose();
		void tick().then(() => returnFocus?.());
	}
	const settings = getLocalSettings();
	let draft = $state($state.snapshot(pickSidebarDisplayPreferences(settings)));
	function reset() {
		const defaults = defaultSidebarDisplayPreferences();
		if (appShell.isMobile) {
			defaults.chatListDock = draft.chatListDock;
			defaults.chatListAutohide = draft.chatListAutohide;
			defaults.fullscreenCoversSidebar = draft.fullscreenCoversSidebar;
		}
		draft = defaults;
	}
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open) close();
	}}
>
	<Dialog.Content
		class="flex max-h-[92dvh] max-w-[calc(100%-1rem)] flex-col gap-0 overflow-hidden p-0 md:max-w-3xl [&_[data-slot=dialog-close]]:inset-e-1 [&_[data-slot=dialog-close]]:top-0 [&_[data-slot=dialog-close]]:p-3.5"
		aria-describedby={undefined}
	>
		<Dialog.Header class="shrink-0 border-b border-border px-4 py-3 text-start md:px-6">
			<Dialog.Title>{m.sidebar_display_configure()}</Dialog.Title>
		</Dialog.Header>
		<div class="min-h-0 overflow-y-auto px-4 py-2 md:p-6">
			<SidebarDisplayFields value={draft} {initialSection} onChange={(next) => (draft = next)} />
		</div>
		<Dialog.Footer class="shrink-0 flex-row items-center border-t border-border px-3 py-3 md:px-6">
			<Button variant="ghost" class="mr-auto min-h-11 px-2" onclick={reset}
				>{m.sidebar_display_reset()}</Button
			>
			<Button variant="outline" class="min-h-11" onclick={close}
				>{m.sidebar_actions_cancel()}</Button
			>
			<Button
				class="min-h-11"
				onclick={() => {
					settings.setSidebarDisplay(draft);
					close();
				}}>{m.sidebar_display_apply()}</Button
			>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
