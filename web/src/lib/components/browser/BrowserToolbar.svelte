<script lang="ts">
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import ArrowRight from '@lucide/svelte/icons/arrow-right';
	import Bot from '@lucide/svelte/icons/bot';
	import Hand from '@lucide/svelte/icons/hand';
	import PanelTopClose from '@lucide/svelte/icons/panel-top-close';
	import RotateCw from '@lucide/svelte/icons/rotate-cw';
	import X from '@lucide/svelte/icons/x';
	import XCircle from '@lucide/svelte/icons/circle-x';
	import ExecutorPill from '$lib/components/shared/ExecutorPill.svelte';
	import ResponsiveSurfaceActions, {
		type ResponsiveSurfaceAction,
	} from '$lib/components/shared/ResponsiveSurfaceActions.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import type { BrowserSurfaceState } from './browser-surface-state.svelte.js';

	let {
		surface,
		onCloseView,
	}: {
		surface: BrowserSurfaceState;
		onCloseView?: () => void;
	} = $props();

	const NAV_BUTTON_CLASS =
		'inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50';

	const tab = $derived(surface.tab);
	const navigable = $derived(Boolean(tab) && surface.executorReady && !surface.agentInControl);
	const actions = $derived.by<ResponsiveSurfaceAction[]>(() => {
		const list: ResponsiveSurfaceAction[] = [];
		if (tab?.holder === 'user')
			list.push({
				id: 'release',
				label: m.browser_let_agent_continue(),
				icon: Bot,
				onclick: () => void surface.letAgentContinue(),
				disabled: surface.exclusiveBusy || !surface.executorReady,
				busy: surface.isPending('control'),
				priority: 2,
				showLabel: true,
			});
		if (tab?.holder === 'agent')
			list.push({
				id: 'take',
				label: m.browser_take_control(),
				icon: Hand,
				onclick: () => void surface.takeControl(),
				disabled: surface.exclusiveBusy || !surface.executorReady,
				busy: surface.isPending('control'),
				priority: 2,
				showLabel: true,
			});
		if (tab)
			list.push({
				id: 'close-tab',
				label: m.browser_close_tab(),
				icon: XCircle,
				onclick: () => void surface.closeTab(),
				disabled: surface.exclusiveBusy || !surface.executorReady,
				busy: surface.isPending('close'),
				priority: 1,
				variant: 'destructive',
			});
		if (onCloseView)
			list.push({
				id: 'close-view',
				label: m.workspace_close_view(),
				icon: PanelTopClose,
				onclick: () => onCloseView?.(),
				priority: 3,
			});
		return list;
	});

	function handleAddressKeydown(event: KeyboardEvent): void {
		if (event.key !== 'Escape') return;
		event.preventDefault();
		surface.cancelAddressEdit();
		(event.currentTarget as HTMLInputElement).blur();
	}
</script>

<div
	class="surface-toolbar relative flex h-10 shrink-0 items-center gap-1 border-b border-border px-2"
>
	<button
		type="button"
		class={NAV_BUTTON_CLASS}
		aria-label={m.browser_back()}
		title={m.browser_back()}
		disabled={!navigable || !tab?.canGoBack}
		onclick={() => void surface.goBack()}
	>
		<ArrowLeft class="h-4 w-4" />
	</button>
	<button
		type="button"
		class={NAV_BUTTON_CLASS}
		aria-label={m.browser_forward()}
		title={m.browser_forward()}
		disabled={!navigable || !tab?.canGoForward}
		onclick={() => void surface.goForward()}
	>
		<ArrowRight class="h-4 w-4" />
	</button>
	<button
		type="button"
		class={NAV_BUTTON_CLASS}
		aria-label={tab?.loading ? m.browser_stop() : m.browser_reload()}
		title={tab?.loading ? m.browser_stop() : m.browser_reload()}
		disabled={!navigable}
		onclick={() => void surface.reloadOrStop()}
	>
		{#if tab?.loading}<X class="h-4 w-4" />{:else}<RotateCw class="h-4 w-4" />{/if}
	</button>
	<form
		class="min-w-0 flex-1"
		onsubmit={(event) => {
			event.preventDefault();
			void surface.submitAddress();
		}}
	>
		<input
			type="text"
			inputmode="url"
			autocomplete="off"
			autocapitalize="off"
			spellcheck="false"
			enterkeyhint="go"
			class="h-8 w-full min-w-0 rounded-md border border-border bg-muted/40 px-2 text-base text-foreground placeholder:text-muted-foreground focus-visible:border-ring focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50 disabled:opacity-50 md:pointer-fine:text-xs"
			aria-label={m.browser_address()}
			placeholder={m.browser_address_placeholder()}
			value={surface.address}
			disabled={!navigable}
			onfocus={() => surface.beginAddressEdit()}
			oninput={(event) => surface.setAddressDraft(event.currentTarget.value)}
			onblur={() => {
				if (!surface.isPending('navigate')) surface.cancelAddressEdit();
			}}
			onkeydown={handleAddressKeydown}
		/>
	</form>
	<ExecutorPill label={surface.executorLabel} class="hidden shrink-0 sm:flex" />
	<ResponsiveSurfaceActions
		class="min-w-0 shrink-0"
		{actions}
		menuLabel={m.workspace_surface_actions()}
	/>
	{#if tab?.loading}
		<div
			class="absolute inset-x-0 bottom-0 h-0.5 animate-pulse bg-primary"
			role="progressbar"
			aria-label={m.browser_page_loading()}
		></div>
	{/if}
</div>
