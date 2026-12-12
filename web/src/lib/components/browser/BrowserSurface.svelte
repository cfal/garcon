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
	const viewer = new BrowserViewerController({
		port: browserTabs,
		ref,
		get inputEnabled() {
			return surface.tab !== null && surface.tab.holder !== 'agent';
		},
		get resizeAllowed() {
			return surface.tab !== null && surface.tab.holder !== 'agent';
		},
		get tabViewport() {
			return surface.tab?.viewport ?? null;
		},
	});
	const open = $derived(surface.view.kind === 'open');
	const closeView = $derived(
		presentation === 'mobile' ? () => void workspace.closeSurface(surfaceId) : undefined,
	);
	const STATUS_BUTTON_CLASS =
		'mt-3 inline-flex items-center gap-1.5 rounded-md border border-border px-3 py-1.5 text-xs text-foreground hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

	$effect(() => {
		if (!visible || !open) return;
		return viewer.watch();
	});

	$effect(() => {
		if (!visible) return;
		viewer.syncViewport();
	});

	$effect(() => {
		if (!visible || open) return;
		untrack(() => surface.ensureListed());
	});

	$effect(() => () => viewer.destroy());
</script>

<div
	class="flex h-full min-h-0 flex-col bg-background text-foreground"
	data-browser-surface={surfaceId}
>
	<BrowserToolbar {surface} onCloseView={closeView} />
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
		{#if current.dialog}
			<BrowserDialogBanner
				dialog={current.dialog}
				busy={surface.isPending('dialog') || !surface.executorReady}
				onanswer={(accept, promptText) => void surface.answerDialog(accept, promptText)}
			/>
		{/if}
		<BrowserViewport
			controller={viewer}
			label={m.browser_viewer_label({ title: browserTabLabel(current) })}
		>
			{#if !viewer.hasFrame}
				<div
					class="pointer-events-none absolute inset-0 grid place-items-center text-sm text-muted-foreground"
					role="status"
				>
					{m.browser_waiting_for_page()}
				</div>
			{/if}
			{#if !surface.executorReady}
				<div
					class="absolute inset-x-0 top-0 border-b border-status-warning-border bg-status-warning px-3 py-1.5 text-xs text-status-warning-foreground"
					role="status"
				>
					{m.browser_executor_reconnecting({ executor: surface.executorLabel })}
				</div>
			{/if}
			{#if surface.agentInControl}
				<div
					class="absolute inset-0 grid place-items-center bg-background/70 p-6 text-center"
					data-browser-agent-overlay
				>
					<div class="max-w-sm space-y-3 rounded-lg border border-border bg-card p-4 shadow-sm">
						<p class="text-sm font-medium text-foreground">{m.browser_agent_in_control()}</p>
						<p class="text-xs text-muted-foreground">{m.browser_agent_in_control_description()}</p>
						<button
							type="button"
							class="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:pointer-events-none disabled:opacity-50"
							disabled={surface.exclusiveBusy || !surface.executorReady}
							onclick={() => void surface.takeControl()}
						>
							<Hand class="h-4 w-4" />
							{m.browser_take_control()}
						</button>
					</div>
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
