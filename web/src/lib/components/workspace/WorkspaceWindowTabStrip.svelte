<script lang="ts">
	import { mergeProps } from 'bits-ui';
	import { ContextMenu, ContextMenuTrigger } from '$lib/components/ui/context-menu';
	import {
		getBrowserTabs,
		getChatSessions,
		getFileSessions,
		getNotifications,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import type { WorkspaceWindowId, WorkspaceWindowTabState } from '$lib/workspace/surface-types.js';
	import type { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
	import { cn } from '$lib/utils/cn';
	import {
		DEFAULT_WINDOW_TAB_MINIMUM_LABELED_WIDTH,
		type WindowTabLabelMode,
	} from './workspace-window-tab-layout.js';
	import WorkspaceWindowTabMenu from './WorkspaceWindowTabMenu.svelte';
	import WorkspaceWindowMenuRoot from './WorkspaceWindowMenuRoot.svelte';
	import { contextMenuPrimitives } from '$lib/components/ui/menu-primitives.js';
	import type { WorkspaceWindowSurfaceMenuItems } from './workspace-window-menu-contract.js';
	import WorkspaceSurfaceIcon from './WorkspaceSurfaceIcon.svelte';
	import ChatActivityIndicator from '$lib/components/chat/ChatActivityIndicator.svelte';
	import type { WorkspaceWindowTabMeasure } from './workspace-window-add-layout.js';
	import {
		DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		type WorkspaceWindowTitlebarMetrics,
	} from './workspace-window-chrome.js';
	import { WorkspaceWindowTabStripState } from './workspace-window-tab-strip-state.svelte.js';
	import X from '@lucide/svelte/icons/x';
	import * as m from '$lib/paraglide/messages.js';

	let {
		windowId,
		tabs,
		hiddenSurfaceIds,
		labelFor,
		onSelect,
		onFocus,
		dnd,
		isCurrent,
		titlebarMetrics = DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		isChatProcessing = () => false,
		onVisibleChange,
		readControlsWidth,
		onMeasureChange,
		surfaceMenuItems,
	}: {
		windowId: WorkspaceWindowId;
		tabs: WorkspaceWindowTabState;
		hiddenSurfaceIds: readonly string[];
		labelFor: (surfaceId: string) => string;
		onSelect: (surfaceId: string) => void;
		onFocus?: (surfaceId: string) => void;
		dnd: WorkspaceWindowDndController;
		isCurrent: boolean;
		titlebarMetrics?: WorkspaceWindowTitlebarMetrics;
		isChatProcessing?: (surfaceId: string) => boolean;
		onVisibleChange?: (ids: readonly string[]) => void;
		readControlsWidth: () => number;
		onMeasureChange?: (measure: WorkspaceWindowTabMeasure | null) => void;
		surfaceMenuItems?: WorkspaceWindowSurfaceMenuItems;
	} = $props();

	const workspace = getWorkspaceCoordinator();
	const sessions = getChatSessions();
	const files = getFileSessions();
	const browserTabs = getBrowserTabs();
	const notifications = getNotifications();
	let tabViewport: HTMLDivElement | null = $state(null);
	let measurementRail: HTMLDivElement | null = $state(null);
	const tabStrip = new WorkspaceWindowTabStripState({
		workspace,
		sessions,
		files,
		browserTabs,
		notifications,
		get windowId() {
			return windowId;
		},
		get tabs() {
			return tabs;
		},
		get labelFor() {
			return labelFor;
		},
		get onSelect() {
			return onSelect;
		},
		get onFocus() {
			return onFocus;
		},
		get dnd() {
			return dnd;
		},
		get isCurrent() {
			return isCurrent;
		},
		get titlebarMetrics() {
			return titlebarMetrics;
		},
		get onVisibleChange() {
			return onVisibleChange;
		},
		get readControlsWidth() {
			return readControlsWidth;
		},
		get onMeasureChange() {
			return onMeasureChange;
		},
		get tabViewport() {
			return tabViewport;
		},
		get measurementRail() {
			return measurementRail;
		},
	});
	tabStrip.watch();

	function tabTreatment(isSelected: boolean, showSelectedBackground: boolean): string {
		if (!isSelected) return 'text-muted-foreground hover:bg-accent/60 hover:text-foreground';
		if (!showSelectedBackground) return 'text-foreground';
		if (isCurrent) return 'bg-workspace-window-tab-selected text-foreground';
		return 'bg-workspace-window-tab-selected-inactive text-foreground';
	}

	function tabFrameClass(mode: WindowTabLabelMode): string {
		return cn(
			'group/window-tab relative flex min-w-0 items-stretch',
			mode === 'full' && 'w-max shrink-0',
			mode === 'truncated' && 'flex-1',
			mode === 'icon-only' && 'shrink-0',
		);
	}

	function iconOnlyWidth(mode: WindowTabLabelMode): string | undefined {
		return mode === 'icon-only' ? `${titlebarMetrics.controlSizePx}px` : undefined;
	}

	function tabPaddingInlineStart(mode: WindowTabLabelMode): string {
		return mode === 'icon-only' ? '0px' : '8px';
	}

	function tabPaddingInlineEnd(mode: WindowTabLabelMode, reservesClose: boolean): string {
		if (mode === 'icon-only') return '0px';
		return reservesClose ? `${titlebarMetrics.tabClosePaddingInlineEndPx}px` : '8px';
	}

	function tabMinimumWidth(mode: WindowTabLabelMode, reservesClose: boolean): string | undefined {
		if (mode !== 'truncated') return undefined;
		const closeWidth = reservesClose ? titlebarMetrics.inlineCloseReservedWidthPx : 0;
		return `${DEFAULT_WINDOW_TAB_MINIMUM_LABELED_WIDTH + closeWidth}px`;
	}
</script>

{#snippet tabButton(surfaceId: string, measurement: boolean, triggerProps: Record<string, unknown>)}
	{@const dropPosition = measurement ? null : tabStrip.tabDropPosition(surfaceId)}
	{@const renderedLabelMode = measurement ? 'full' : tabStrip.labelModeFor(surfaceId)}
	{@const composedTriggerProps = measurement
		? triggerProps
		: mergeProps(triggerProps, {
				onpointerdown: (event: PointerEvent) => tabStrip.pressTab(event, surfaceId),
			})}
	{@const chatIsProcessing = !measurement && isChatProcessing(surfaceId)}
	{@const processingStatusId = `${windowId}-tab-${surfaceId}-processing`}
	{@const isSelected = !measurement && tabs.activeId === surfaceId}
	{@const showSelectedBackground = isSelected && tabs.order.length > 1}
	<button
		{...composedTriggerProps}
		type="button"
		role={measurement ? undefined : 'tab'}
		id={measurement ? undefined : `${windowId}-tab-${surfaceId}`}
		aria-controls={measurement ? undefined : `${windowId}-panel-${surfaceId}`}
		aria-selected={measurement ? undefined : tabs.activeId === surfaceId}
		aria-label={measurement ? undefined : labelFor(surfaceId)}
		aria-describedby={chatIsProcessing ? processingStatusId : undefined}
		aria-keyshortcuts={!measurement && tabStrip.supportsInlineClose(surfaceId)
			? 'Delete'
			: undefined}
		tabindex={measurement ? -1 : tabs.activeId === surfaceId ? 0 : -1}
		data-workspace-tab-label-mode={measurement ? undefined : renderedLabelMode}
		class={cn(
			'relative flex w-full min-w-0 items-center gap-1.5 whitespace-nowrap rounded-md text-xs',
			'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
			renderedLabelMode === 'icon-only' && 'shrink-0 justify-center',
			tabTreatment(isSelected, showSelectedBackground),
		)}
		style:height={`${titlebarMetrics.controlSizePx}px`}
		style:width={iconOnlyWidth(renderedLabelMode)}
		style:font-size={`calc(${titlebarMetrics.labelFontSizePx}px * var(--interface-font-scale, 1))`}
		style:padding-left={tabPaddingInlineStart(renderedLabelMode)}
		style:padding-right={tabPaddingInlineEnd(
			renderedLabelMode,
			tabStrip.supportsInlineClose(surfaceId),
		)}
		title={tabStrip.tooltipFor(surfaceId)}
		draggable={!measurement && tabStrip.canDrag(surfaceId) ? true : undefined}
		ondragstart={!measurement ? (event) => tabStrip.startTabDrag(event, surfaceId) : undefined}
		ondragover={!measurement ? (event) => tabStrip.previewTabDrop(surfaceId, event) : undefined}
		ondrop={!measurement ? (event) => void tabStrip.commitTabDrop(surfaceId, event) : undefined}
		ondragend={!measurement ? () => tabStrip.endTabDrag() : undefined}
		onclick={measurement ? undefined : (event) => tabStrip.clickTab(event, surfaceId)}
		onfocus={measurement ? undefined : (event) => tabStrip.focusTab(event, surfaceId)}
		onkeydown={measurement ? undefined : (event) => tabStrip.handleKeydown(event, surfaceId)}
	>
		{#if dropPosition}
			<span
				data-workspace-tab-drop-position={dropPosition}
				class="pointer-events-none absolute inset-y-1 w-0.5 rounded-full bg-primary"
				class:left-0={dropPosition === 'before'}
				class:right-0={dropPosition === 'after'}
			></span>
		{/if}
		{#if chatIsProcessing}
			<ChatActivityIndicator
				status="working"
				descriptionId={processingStatusId}
				spinnerSizePx={titlebarMetrics.iconSizePx}
			/>
		{:else}
			<WorkspaceSurfaceIcon
				kind={tabStrip.kindForSurface(surfaceId)}
				size={titlebarMetrics.iconSizePx}
			/>
		{/if}
		<span
			class={cn(
				'min-w-0',
				renderedLabelMode === 'truncated' && 'truncate',
				renderedLabelMode === 'icon-only' && 'sr-only',
			)}>{labelFor(surfaceId)}</span
		>
		{#if !measurement && tabStrip.supportsInlineClose(surfaceId) && renderedLabelMode !== 'icon-only'}
			<span
				aria-hidden="true"
				data-workspace-window-tab-close={surfaceId}
				data-disabled={tabStrip.isCloseBlocked(surfaceId) ? '' : undefined}
				class="pointer-events-none absolute right-0.5 top-1/2 z-10 flex -translate-y-1/2 items-center justify-center rounded text-muted-foreground opacity-0 transition-[color,background-color,opacity] group-focus-within/window-tab:pointer-events-auto group-focus-within/window-tab:opacity-100 [@media(hover:hover)_and_(pointer:fine)]:group-hover/window-tab:pointer-events-auto [@media(hover:hover)_and_(pointer:fine)]:group-hover/window-tab:opacity-100 hover:bg-accent hover:text-foreground data-[disabled]:cursor-not-allowed data-[disabled]:text-muted-foreground/40"
				style:height={`${titlebarMetrics.compactControlSizePx}px`}
				style:width={`${titlebarMetrics.compactControlSizePx}px`}
			>
				<X size={titlebarMetrics.iconSizePx} />
			</span>
		{/if}
	</button>
{/snippet}

{#snippet tab(surfaceId: string, measurement = false)}
	{@const renderedLabelMode = measurement ? 'full' : tabStrip.labelModeFor(surfaceId)}
	{@const showInlineClose =
		tabStrip.supportsInlineClose(surfaceId) && renderedLabelMode !== 'icon-only'}
	<div
		class={tabFrameClass(renderedLabelMode)}
		style:height={`${titlebarMetrics.controlSizePx}px`}
		style:width={iconOnlyWidth(renderedLabelMode)}
		style:min-width={tabMinimumWidth(renderedLabelMode, showInlineClose)}
		data-window-tab-measure-id={measurement ? surfaceId : undefined}
	>
		{#if measurement || tabStrip.singleTabMenuSurfaceId || !tabStrip.hasContextMenu(surfaceId)}
			{@render tabButton(surfaceId, measurement, {})}
		{:else}
			<WorkspaceWindowMenuRoot
				root={ContextMenu}
				open={tabStrip.tabMenuSurfaceId === surfaceId}
				onOpenChange={(open) => tabStrip.setTabMenuOpen(surfaceId, open)}
			>
				{#snippet trigger()}
					<ContextMenuTrigger>
						{#snippet child({ props })}
							{@render tabButton(surfaceId, false, props)}
						{/snippet}
					</ContextMenuTrigger>
				{/snippet}
				<WorkspaceWindowTabMenu
					menu={contextMenuPrimitives}
					{windowId}
					{tabs}
					{surfaceId}
					{hiddenSurfaceIds}
					{labelFor}
					{onSelect}
					{surfaceMenuItems}
				/>
			</WorkspaceWindowMenuRoot>
		{/if}
	</div>
{/snippet}

{#snippet tabList(triggerProps: Record<string, unknown>)}
	<div
		{...triggerProps}
		bind:this={tabViewport}
		class="flex min-w-0 flex-1 items-center gap-0.5 overflow-hidden"
		role="tablist"
		tabindex="-1"
		aria-label={m.workspace_window_views()}
		data-workspace-window-tabs={windowId}
		data-workspace-tab-label-mode={tabStrip.labelMode}
		ondragover={(event) => tabStrip.previewTabListDrop(event)}
		ondrop={(event) => void tabStrip.commitTabDrop(null, event)}
	>
		{#each tabStrip.displayedSurfaceIds as surfaceId (surfaceId)}
			{@render tab(surfaceId)}
		{/each}
	</div>
{/snippet}

{#if tabStrip.singleTabMenuSurfaceId}
	<WorkspaceWindowMenuRoot
		root={ContextMenu}
		bind:open={tabStrip.singleTabMenuOpen}
		onOpenChange={(open) => tabStrip.setSingleTabMenuOpen(open)}
	>
		{#snippet trigger()}
			<ContextMenuTrigger>
				{#snippet child({ props })}
					{@render tabList({ ...props, disabled: undefined })}
				{/snippet}
			</ContextMenuTrigger>
		{/snippet}
		<WorkspaceWindowTabMenu
			menu={contextMenuPrimitives}
			{windowId}
			{tabs}
			surfaceId={tabStrip.singleTabMenuSurfaceId}
			{hiddenSurfaceIds}
			{labelFor}
			{onSelect}
			{surfaceMenuItems}
			onContextMenuCloseAutoFocus={(event) => tabStrip.restoreSingleTabMenuFocus(event)}
			onContextMenuInteractOutside={(event) => tabStrip.interactOutsideSingleTabMenu(event)}
			onContextMenuKeydownCapture={(event) => tabStrip.handleSingleTabMenuKeydown(event)}
		/>
	</WorkspaceWindowMenuRoot>
{:else}
	{@render tabList({})}
{/if}

<div
	bind:this={measurementRail}
	class="pointer-events-none invisible absolute -left-[10000px] top-0 flex items-center gap-0.5"
	aria-hidden="true"
>
	{#each tabs.order as surfaceId (surfaceId)}
		{@render tab(surfaceId, true)}
	{/each}
</div>
