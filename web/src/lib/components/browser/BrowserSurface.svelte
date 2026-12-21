<script lang="ts">
	import { untrack } from 'svelte';
	import Hand from '@lucide/svelte/icons/hand';
	import X from '@lucide/svelte/icons/x';
	import { getBrowserTabs, getWorkspaceCoordinator } from '$lib/context';
	import { browserTabRef, type BrowserTabRef } from '$lib/browser/tabs/browser-tab-reference.js';
	import {
		browserCloseReasonLabel,
		browserTabLabel,
	} from '$lib/browser/tabs/browser-tab-display.js';
	import { BrowserViewerController } from '$lib/browser/viewer/browser-viewer-controller.svelte.js';
	import { browserSurfaceId, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import { BrowserSurfaceState } from './browser-surface-state.svelte.js';
	import BrowserToolbar from './BrowserToolbar.svelte';
	import BrowserViewport from './BrowserViewport.svelte';
	import BrowserDialogBanner from './BrowserDialogBanner.svelte';
	import BrowserDownloadsList from './BrowserDownloadsList.svelte';

	let {
		tab,
		presentation,
		visible,
	}: {
		tab: BrowserTabRef;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
	} = $props();

	const browserTabs = getBrowserTabs();
	const workspace = getWorkspaceCoordinator();
	const ref = untrack(() => browserTabRef(tab));
	const surfaceId = browserSurfaceId(ref);
	const surface = new BrowserSurfaceState({
		tabs: browserTabs,
		ref,
		closeTab: () => workspace.closeBrowserTab(ref),
	});
	let toolbar: ReturnType<typeof BrowserToolbar>;
	let takeControl = $state<HTMLButtonElement>();

	function exitViewer(): void {
		if (surface.agentInControl) takeControl?.focus();
		else toolbar.focusAddress();
	}

	const viewer = new BrowserViewerController({
		port: browserTabs,
		ref,
		get inputEnabled() {
			return canResize;
		},
		get resizeAllowed() {
			return canResize;
		},
		get tabViewport() {
			return surface.tab?.viewport ?? null;
		},
	});
	let visibilityState = $state<typeof document.visibilityState>();
	const preview = $derived(browserTabs.previewStatus);
	const open = $derived(surface.view.kind === 'open');
	const canResize = $derived(
		visible &&
			open &&
			surface.executorReady &&
			!surface.isPending('control') &&
			surface.tab?.holder !== 'agent',
	);
	const closeView = $derived(
		presentation === 'mobile' ? () => void workspace.closeSurface(surfaceId) : undefined,
	);
	const STATUS_BUTTON_CLASS =
		'mt-3 inline-flex items-center gap-1.5 rounded-md border border-border px-3 py-1.5 text-xs text-foreground hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

	$effect(() => {
		if (!visible || !open || visibilityState !== 'visible' || viewer.decodePaused) return;
		return untrack(() => viewer.watch());
	});

	$effect(() => {
		if (preview !== 'live' && viewer.hasFrame) viewer.stale = true;
	});

	$effect(() => {
		viewer.syncViewport();
	});

	$effect(() => {
		if (!visible || open) return;
		untrack(() => surface.ensureListed());
	});

	$effect(() => () => viewer.destroy());
</script>

<svelte:document bind:visibilityState />

<div
	class="flex h-full min-h-0 flex-col bg-background text-foreground"
	data-browser-surface={surfaceId}
>
	<BrowserToolbar bind:this={toolbar} {surface} onCloseView={closeView} />
	{#if surface.actionError || surface.streamError}
		<div
			role="alert"
			class="flex shrink-0 items-center gap-2 border-b border-status-error-border bg-status-error px-3 py-1.5 text-xs text-status-error-foreground"
		>
			<span class="min-w-0 flex-1 break-words">{surface.actionError ?? surface.streamError}</span>
			<button
				type="button"
				class="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				aria-label={m.browser_dismiss_error()}
				title={m.browser_dismiss_error()}
				onclick={() => surface.dismissError()}
			>
				<X class="h-3.5 w-3.5" />
			</button>
		</div>
	{/if}
	{#if surface.view.kind === 'open'}
		{@const current = surface.view.tab}
		{#if surface.agentInControl}
			<div
				class="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-status-info-border bg-status-info px-2 py-1 text-xs text-status-info-foreground"
			>
				<span role="status">{m.browser_agent_in_control()}</span>
				<button
					bind:this={takeControl}
					type="button"
					class="inline-flex min-h-8 items-center gap-1.5 rounded-md bg-primary px-3 font-medium text-primary-foreground hover:bg-primary/90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50"
					disabled={surface.exclusiveBusy || !surface.executorReady}
					onclick={() => void surface.takeControl()}
				>
					<Hand class="size-4" />
					{m.browser_take_control()}
				</button>
			</div>
		{/if}
		{#if current.dialog}
			{#key current.dialog.dialogId}
				<BrowserDialogBanner
					dialog={current.dialog}
					busy={surface.agentInControl || surface.exclusiveBusy || !surface.executorReady}
					onanswer={(dialogId, accept, promptText) =>
						void surface.answerDialog(dialogId, accept, promptText)}
				/>
			{/key}
		{/if}
		<BrowserViewport
			watching={surface.agentInControl}
			onExitViewer={exitViewer}
			controller={viewer}
			label={m.browser_viewer_label({ title: browserTabLabel(current) })}
		>
			{#if !viewer.hasFrame && !viewer.decodePaused && preview === 'live'}
				<div
					class="pointer-events-none absolute inset-0 grid place-items-center text-sm text-muted-foreground"
					role="status"
				>
					{m.browser_waiting_for_page()}
				</div>
			{/if}
			{#if !surface.executorReady || preview !== 'live' || viewer.stale || viewer.decodePaused}
				<div
					class="absolute inset-x-0 top-0 border-b border-status-warning-border bg-status-warning px-3 py-1.5 text-xs text-status-warning-foreground"
					role="status"
				>
					{#if viewer.decodePaused}
						{m.browser_preview_paused()}
					{:else if !surface.executorReady}
						{m.browser_executor_reconnecting({ executor: surface.executorLabel })}
					{:else if preview === 'unavailable' && browserTabs.streamConnected}
						{m.browser_preview_unavailable()}
					{:else if preview === 'reconnecting' || !browserTabs.streamConnected}
						{m.browser_preview_reconnecting()}
					{:else if preview !== 'live'}
						{m.browser_preview_connecting()}
					{/if}
					{#if viewer.hasFrame}
						{m.browser_preview_stale()}
					{/if}
				</div>
			{/if}
		</BrowserViewport>
		{#if current.downloads.length > 0}
			<BrowserDownloadsList downloads={current.downloads} executorLabel={surface.executorLabel} />
		{/if}
	{:else}
		<div class="grid min-h-0 flex-1 place-items-center p-6 text-center" role="status">
			<div class="max-w-sm text-sm text-muted-foreground">
				{#if surface.view.kind === 'loading'}
					<p>{m.browser_loading_tab()}</p>
				{:else if surface.view.kind === 'executor-unavailable'}
					<p>{m.browser_executor_unavailable({ executor: surface.executorLabel })}</p>
				{:else if surface.view.kind === 'browser-unavailable'}
					<p class="font-medium text-foreground">{m.browser_unavailable_title()}</p>
					<p class="mt-1 break-words">{surface.view.reason ?? m.browser_unavailable_generic()}</p>
				{:else if surface.view.kind === 'list-failed'}
					<p>{surface.view.error ?? m.browser_list_failed()}</p>
					<button type="button" class={STATUS_BUTTON_CLASS} onclick={() => surface.retryList()}>
						{m.common_retry()}
					</button>
				{:else}
					<p class="font-medium text-foreground">{m.browser_tab_closed_title()}</p>
					<p class="mt-1">{browserCloseReasonLabel(surface.view.reason)}</p>
					<button
						type="button"
						class={STATUS_BUTTON_CLASS}
						onclick={() => void workspace.closeSurface(surfaceId)}
						disabled={workspace.isSurfaceCloseBlocked(surfaceId)}
					>
						<X class="h-3.5 w-3.5" />
						{m.workspace_close_view()}
					</button>
				{/if}
			</div>
		</div>
	{/if}
</div>
