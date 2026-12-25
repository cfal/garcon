<script lang="ts">
	import { tick } from 'svelte';
	import { getAppShell, getLocalSettings } from '$lib/context';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import SidebarDisplayFields from './SidebarDisplayFields.svelte';
	import {
		defaultSidebarDisplayPreferences,
		pickSidebarDisplayPreferences,
		type SidebarDisplaySection,
	} from '$lib/sidebar/display/sidebar-display-options';
	import * as m from '$lib/paraglide/messages.js';

	let {
		onClose,
		returnFocus,
		initialSection,
	}: {
		onClose: () => void;
		returnFocus?: () => void;
		initialSection?: SidebarDisplaySection;
	} = $props();
	const appShell = getAppShell();
	const settings = getLocalSettings();
	let draft = $state.raw($state.snapshot(pickSidebarDisplayPreferences(settings)));
	let body: HTMLDivElement;

	function focusSection(event: Event) {
		if (!initialSection || initialSection === 'overview') return;
		const control = body.querySelector<HTMLElement>(`[data-sidebar-section="${initialSection}"]`);
		if (!control) return;
		event.preventDefault();
		control.focus();
	}

	async function close() {
		onClose();
		await tick();
		returnFocus?.();
	}

	function reset() {
		draft = defaultSidebarDisplayPreferences(appShell.isMobile ? draft : undefined);
	}

	function apply() {
		settings.setSidebarDisplay(draft);
		void close();
	}
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open) void close();
	}}
>
	<Dialog.Content
		class="flex max-h-[calc(var(--app-height,100dvh)*0.92)] w-[calc(var(--app-width,100%)-1rem)] max-w-[calc(var(--app-width,100%)-1rem)] flex-col gap-0 overflow-hidden p-0 sm:max-w-xl [&_[data-slot=dialog-close]]:inset-e-1 [&_[data-slot=dialog-close]]:top-0 [&_[data-slot=dialog-close]]:p-3.5"
		aria-describedby={undefined}
		onOpenAutoFocus={focusSection}
	>
		<Dialog.Header class="shrink-0 border-b border-border px-4 py-3 text-start md:px-6">
			<Dialog.Title>{m.sidebar_display_configure()}</Dialog.Title>
		</Dialog.Header>
		<div bind:this={body} class="min-h-0 overflow-y-auto px-4 py-2 md:px-6 md:py-4">
			<SidebarDisplayFields value={draft} {initialSection} onChange={(next) => (draft = next)} />
		</div>
		<Dialog.Footer class="shrink-0 flex-row items-center border-t border-border px-3 py-3 md:px-6">
			<Button variant="ghost" class="mr-auto min-h-11 px-2" onclick={reset}
				>{m.sidebar_display_reset()}</Button
			>
			<Button variant="outline" class="min-h-11 max-[23rem]:px-2" onclick={close}
				>{m.sidebar_actions_cancel()}</Button
			>
			<Button class="min-h-11 max-[23rem]:px-2" onclick={apply}>{m.sidebar_display_apply()}</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
