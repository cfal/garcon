<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { mergeProps } from 'bits-ui';
	import { tabbable } from 'tabbable';
	import { ContextMenu, ContextMenuTrigger } from '$lib/components/ui/context-menu';
	import {
		getBrowserTabs,
		getChatSessions,
		getFileSessions,
		getNotifications,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import type {
		ActiveSurfaceKind,
		WorkspaceWindowId,
		WorkspaceWindowTabState,
	} from '$lib/workspace/surface-types.js';
	import type { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
	import { cn } from '$lib/utils/cn';
	import { createAnimationFrameResizeObserver } from '$lib/utils/animation-frame-resize-observer.js';
	import {
		DEFAULT_WINDOW_TAB_MINIMUM_LABELED_WIDTH,
		sameTabPresentation,
		sameVisibleTabs,
		resolveWindowTabPresentation,
		type WindowTabLabelMode,
		type WindowTabPresentation,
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
	import X from '@lucide/svelte/icons/x';
	import * as m from '$lib/paraglide/messages.js';

	interface TabMenuTarget {
		surfaceId: string;
		chatId: string | null;
	}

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
	let tabPresentation = $state.raw<WindowTabPresentation | null>(null);
	let lastMeasure = $state.raw<WorkspaceWindowTabMeasure | null>();
	let lastVisibleIds: readonly string[] | undefined;
	let closeFocusReturnTarget: HTMLElement | null = null;
	let singleTabMenuOpen = $state(false);
	let singleTabMenuShouldRestoreTabFocus = true;
	let singleTabMenuTarget: TabMenuTarget | null = null;
	let tabMenuTarget = $state.raw<TabMenuTarget | null>(null);
	const measurementTabKey = $derived(JSON.stringify(tabs.order.map((id) => [id, labelFor(id)])));
	const displayedSurfaceIds = $derived(tabPresentation?.visibleIds ?? tabs.order);
	const labelMode = $derived(tabPresentation?.labelMode ?? 'full');
	const singleTabMenuSurfaceId = $derived.by(() => {
		const [surfaceId] = tabs.order;
		return tabs.order.length === 1 && surfaceId && hasContextMenu(surfaceId) ? surfaceId : null;
	});

	$effect.pre(() => {
		displayedSurfaceIds;
		const menuSurfaceId = singleTabMenuSurfaceId;
		if (!menuSurfaceId) singleTabMenuOpen = false;
		const viewport = untrack(() => tabViewport);
		const focusedElement = document.activeElement;
		if (focusedElement instanceof HTMLElement && viewport?.contains(focusedElement)) {
			void restoreTabStripFocus(focusedElement);
		}
	});

	$effect(() => {
		void measurementTabKey;
		void titlebarMetrics.controlSizePx;
		const viewport = tabViewport;
		const rail = measurementRail;
		if (!viewport || !rail || typeof ResizeObserver === 'undefined') return;
		const observer = createAnimationFrameResizeObserver(recomputeVisibleTabs);
		observer.observe(viewport);
		observer.observe(rail);
		for (const item of rail.querySelectorAll<HTMLElement>('[data-window-tab-measure-id]')) {
			observer.observe(item);
		}
		queueMicrotask(recomputeVisibleTabs);
		return () => observer.disconnect();
	});

	$effect(() => {
		tabs.activeId;
		if (typeof ResizeObserver === 'undefined') return;
		untrack(() => queueMicrotask(recomputeVisibleTabs));
	});

	$effect(() => {
		const measure = lastMeasure;
		const publish = onMeasureChange;
		if (measure === undefined || !publish) return;
		const frame = requestAnimationFrame(() => publish(measure));
		return () => cancelAnimationFrame(frame);
	});

	$effect(() => {
		const ids = displayedSurfaceIds;
		if (lastVisibleIds && sameVisibleTabs(lastVisibleIds, ids)) return;
		lastVisibleIds = ids;
		untrack(() => onVisibleChange?.(ids));
	});

	$effect(() => {
		if (singleTabMenuOpen && singleTabMenuTarget && !isMenuTargetCurrent(singleTabMenuTarget)) {
			singleTabMenuShouldRestoreTabFocus = false;
			singleTabMenuOpen = false;
		}
		if (
			tabMenuTarget &&
			(singleTabMenuSurfaceId !== null ||
				!displayedSurfaceIds.includes(tabMenuTarget.surfaceId) ||
				!isMenuTargetCurrent(tabMenuTarget))
		) {
			tabMenuTarget = null;
		}
	});

	function captureMenuTarget(surfaceId: string): TabMenuTarget {
		const surface = workspace.layout.surface(surfaceId);
		return { surfaceId, chatId: surface?.type === 'chat' ? surface.chatId : null };
	}

	function isMenuTargetCurrent(target: TabMenuTarget): boolean {
		const surface = workspace.layout.surface(target.surfaceId);
		return Boolean(
			surface &&
			tabs.order.includes(target.surfaceId) &&
			(surface.type === 'chat' ? surface.chatId : null) === target.chatId,
		);
	}

	function handleTabMenuOpenChange(surfaceId: string, open: boolean): void {
		if (open) tabMenuTarget = captureMenuTarget(surfaceId);
		else if (tabMenuTarget?.surfaceId === surfaceId) tabMenuTarget = null;
	}

	function surfaceKind(surfaceId: string): ActiveSurfaceKind {
		const surface = workspace.layout.surface(surfaceId);
		if (!surface) return 'file';
		return surface.type === 'singleton' ? surface.kind : surface.type;
	}

	function labelModeFor(surfaceId: string): WindowTabLabelMode {
		if (tabPresentation?.labelMode !== 'active-title') return tabPresentation?.labelMode ?? 'full';
		return surfaceId === tabPresentation.activeTitleId ? 'truncated' : 'icon-only';
	}

	function tooltipFor(surfaceId: string): string {
		const label = labelFor(surfaceId);
		const surface = workspace.layout.surface(surfaceId);
		if (surface?.type === 'file') {
			return files.get(surface.fileSessionId)?.fullPath ?? label;
		}
		if (surface?.type === 'browser') {
			const url = browserTabs.tab(surface)?.url;
			const host = browserTabs.executorLabel(surface.executorId);
			return url ? `${label}\n${url}\n${host}` : `${label}\n${host}`;
		}
		if (surface?.type !== 'chat' || !surface.chatId) return label;
		const projectPath = sessions.byId[surface.chatId]?.projectPath;
		if (!projectPath) return label;
		return `${label}\n${projectPath}\n${surface.chatId}`;
	}

	function canDrag(surfaceId: string): boolean {
		const surface = workspace.layout.surface(surfaceId);
		if (!surface || surface.type === 'terminal-launcher') return false;
		return surface.type !== 'chat' || Boolean(surface.chatId);
	}

	function hasContextMenu(surfaceId: string): boolean {
		const surface = workspace.layout.surface(surfaceId);
		return Boolean(surface && surface.type !== 'terminal-launcher');
	}

	function supportsInlineClose(surfaceId: string): boolean {
		const surface = workspace.layout.surface(surfaceId);
		return Boolean(surface && surface.type !== 'terminal-launcher');
	}

	function recomputeVisibleTabs(): void {
		if (!tabViewport || !measurementRail) return;
		const widths = new Map<string, number>();
		for (const item of measurementRail.querySelectorAll<HTMLElement>(
			'[data-window-tab-measure-id]',
		)) {
			const surfaceId = item.dataset.windowTabMeasureId;
			if (surfaceId) widths.set(surfaceId, item.getBoundingClientRect().width);
		}
		const viewportWidth = tabViewport.clientWidth;
		const measuredGap = Number.parseFloat(getComputedStyle(measurementRail).columnGap);
		const tabGap = Number.isFinite(measuredGap) ? measuredGap : 2;
		const hasCompleteMeasurements = tabs.order.every((surfaceId) => widths.has(surfaceId));
		const measure = hasCompleteMeasurements
			? {
					naturalWidth: tabs.order.reduce(
						(sum, surfaceId, index) =>
							sum + (widths.get(surfaceId) ?? 0) + (index > 0 ? tabGap : 0),
						0,
					),
					viewportWidth,
					controlsWidth: readControlsWidth(),
				}
			: null;
		if (
			lastMeasure === undefined ||
			measure?.naturalWidth !== lastMeasure?.naturalWidth ||
			measure?.viewportWidth !== lastMeasure?.viewportWidth ||
			measure?.controlsWidth !== lastMeasure?.controlsWidth
		) {
			lastMeasure = measure;
		}
		const nextPresentation = resolveWindowTabPresentation({
			order: tabs.order,
			activeId: tabs.activeId,
			activeTitleId: surfaceKind(tabs.activeId) === 'chat' ? tabs.activeId : null,
			availableWidth: viewportWidth,
			widths,
			gap: tabGap,
			iconWidth: titlebarMetrics.controlSizePx,
			trailingReservedWidths: new Map(
				tabs.order.flatMap((surfaceId) =>
					supportsInlineClose(surfaceId)
						? [[surfaceId, titlebarMetrics.inlineCloseReservedWidthPx] as const]
						: [],
				),
			),
		});
		if (!sameTabPresentation(tabPresentation, nextPresentation)) tabPresentation = nextPresentation;
	}

	function notifyFailure(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	function handleKeydown(event: KeyboardEvent, surfaceId: string): void {
		if (singleTabMenuOpen && event.key === 'Tab') {
			void handleSingleTabMenuKeydown(event);
			return;
		}
		const buttons = Array.from(
			tabViewport?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? [],
		);
		const index = buttons.indexOf(event.currentTarget as HTMLButtonElement);
		if (index < 0 || buttons.length === 0) return;
		let nextIndex: number;
		if (event.key === 'ArrowLeft') nextIndex = (index - 1 + buttons.length) % buttons.length;
		else if (event.key === 'ArrowRight') nextIndex = (index + 1) % buttons.length;
		else if (event.key === 'Home') nextIndex = 0;
		else if (event.key === 'End') nextIndex = buttons.length - 1;
		else if (event.key === 'Enter' || event.key === ' ') {
			event.preventDefault();
			onSelect(surfaceId);
			return;
		} else if (event.key === 'Delete' && supportsInlineClose(surfaceId)) {
			event.preventDefault();
			if (!workspace.isSurfaceCloseBlocked(surfaceId)) {
				void closeTab(surfaceId, event.currentTarget as HTMLButtonElement);
			}
			return;
		} else return;
		event.preventDefault();
		buttons[nextIndex]?.focus();
	}

	function handleTabDragStart(event: DragEvent, surfaceId: string): void {
		const sourceIndex = tabs.order.indexOf(surfaceId);
		if (sourceIndex >= 0) dnd.beginSurfaceTabDrag(surfaceId, windowId, sourceIndex, event);
	}

	async function commitTabDrop(referenceSurfaceId: string | null, event: DragEvent): Promise<void> {
		const commit = dnd.handleTabDrop(windowId, referenceSurfaceId, event);
		if (!commit || commit.payload.kind !== 'surface-tab' || commit.target.kind !== 'tab') return;
		try {
			await workspace.moveTabToWindow(
				commit.payload.surfaceId,
				commit.target.windowId,
				commit.target.index,
			);
		} catch (error) {
			notifyFailure(error);
		}
	}

	function tabDropPosition(surfaceId: string): 'before' | 'after' | null {
		const target = dnd.activeTarget;
		if (target?.kind !== 'tab' || target.windowId !== windowId) return null;
		return target.referenceSurfaceId === surfaceId ? target.position : null;
	}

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

	function rememberCloseFocusReturnTarget(target: EventTarget | null): void {
		if (target instanceof HTMLElement && !target.closest('[data-workspace-window-tab-close]')) {
			closeFocusReturnTarget = target;
		}
	}

	function isInlineCloseTarget(target: EventTarget | null, surfaceId: string): boolean {
		return (
			target instanceof Element &&
			target.closest<HTMLElement>('[data-workspace-window-tab-close]')?.dataset
				.workspaceWindowTabClose === surfaceId
		);
	}

	function restoreFocusAfterClose(
		trigger: HTMLButtonElement,
		returnTarget: HTMLElement | null,
	): void {
		if (trigger.isConnected) return;
		if (document.activeElement !== trigger && document.activeElement !== document.body) return;
		if (returnTarget?.isConnected) {
			returnTarget.focus();
			return;
		}
		if (!isCurrent) return;
		focusSelectedTab();
	}

	async function closeTab(surfaceId: string, trigger: HTMLButtonElement): Promise<void> {
		const returnTarget = closeFocusReturnTarget;
		try {
			await workspace.closeSurface(surfaceId);
		} catch (error) {
			notifyFailure(error);
		} finally {
			await tick();
			restoreFocusAfterClose(trigger, returnTarget);
		}
	}

	function focusSelectedTab(): void {
		tabViewport?.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')?.focus();
	}

	async function restoreTabStripFocus(previouslyFocused: HTMLElement): Promise<void> {
		await tick();
		if (previouslyFocused.isConnected || document.activeElement !== document.body) return;
		focusSelectedTab();
	}

	function handleSingleTabMenuInteractOutside(event: PointerEvent): void {
		if (
			event.target instanceof Element &&
			event.target.closest('[data-slot="context-menu-sub-content"]')
		) {
			return;
		}
		singleTabMenuShouldRestoreTabFocus = false;
	}

	function handleSingleTabMenuOpenChange(open: boolean): void {
		if (open && singleTabMenuSurfaceId) {
			singleTabMenuTarget = captureMenuTarget(singleTabMenuSurfaceId);
			singleTabMenuShouldRestoreTabFocus = true;
		}
	}

	function restoreSingleTabMenuFocus(event: Event): void {
		event.preventDefault();
		if (!singleTabMenuShouldRestoreTabFocus) return;
		queueMicrotask(() => {
			const activeElement = document.activeElement;
			if (
				activeElement instanceof Element &&
				activeElement.closest('[data-slot="dialog-content"]')
			) {
				return;
			}
			focusSelectedTab();
		});
	}

	async function handleSingleTabMenuKeydown(event: KeyboardEvent): Promise<void> {
		if (event.key !== 'Tab') return;
		const selectedTab = tabViewport?.querySelector<HTMLButtonElement>(
			'[role="tab"][aria-selected="true"]',
		);
		if (!selectedTab) return;
		const tabStops = tabbable(document.body);
		const selectedTabIndex = tabStops.indexOf(selectedTab);
		if (selectedTabIndex < 0) return;
		const targetIndex = selectedTabIndex + (event.shiftKey ? -1 : 1);
		const focusTarget = tabStops[targetIndex];
		if (!focusTarget) return;

		event.preventDefault();
		singleTabMenuShouldRestoreTabFocus = false;
		singleTabMenuOpen = false;
		await tick();
		focusTarget.focus();
	}
</script>

{#snippet tabButton(surfaceId: string, measurement: boolean, triggerProps: Record<string, unknown>)}
	{@const dropPosition = measurement ? null : tabDropPosition(surfaceId)}
	{@const renderedLabelMode = measurement ? 'full' : labelModeFor(surfaceId)}
	{@const composedTriggerProps = measurement
		? triggerProps
		: mergeProps(triggerProps, {
				onpointerdown: (event: PointerEvent) => {
					if (isInlineCloseTarget(event.target, surfaceId)) {
						event.preventDefault();
						event.stopPropagation();
						rememberCloseFocusReturnTarget(document.activeElement);
						return;
					}
					onFocus?.(surfaceId);
				},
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
		aria-keyshortcuts={!measurement && supportsInlineClose(surfaceId) ? 'Delete' : undefined}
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
		style:padding-right={tabPaddingInlineEnd(renderedLabelMode, supportsInlineClose(surfaceId))}
		title={tooltipFor(surfaceId)}
		draggable={!measurement && canDrag(surfaceId) ? true : undefined}
		ondragstart={!measurement ? (event) => handleTabDragStart(event, surfaceId) : undefined}
		ondragover={!measurement
			? (event) => dnd.handleTabDragOver(windowId, surfaceId, event)
			: undefined}
		ondrop={!measurement ? (event) => void commitTabDrop(surfaceId, event) : undefined}
		ondragend={!measurement ? () => dnd.endDrag() : undefined}
		onclick={measurement
			? undefined
			: (event) => {
					if (!isInlineCloseTarget(event.target, surfaceId)) {
						onSelect(surfaceId);
						return;
					}
					event.stopPropagation();
					if (!workspace.isSurfaceCloseBlocked(surfaceId)) {
						void closeTab(surfaceId, event.currentTarget);
					}
				}}
		onfocus={measurement
			? undefined
			: (event) => {
					rememberCloseFocusReturnTarget(event.relatedTarget);
					onFocus?.(surfaceId);
				}}
		onkeydown={measurement ? undefined : (event) => handleKeydown(event, surfaceId)}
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
			<WorkspaceSurfaceIcon kind={surfaceKind(surfaceId)} size={titlebarMetrics.iconSizePx} />
		{/if}
		<span
			class={cn(
				'min-w-0',
				renderedLabelMode === 'truncated' && 'truncate',
				renderedLabelMode === 'icon-only' && 'sr-only',
			)}>{labelFor(surfaceId)}</span
		>
		{#if !measurement && supportsInlineClose(surfaceId) && renderedLabelMode !== 'icon-only'}
			<span
				aria-hidden="true"
				data-workspace-window-tab-close={surfaceId}
				data-disabled={workspace.isSurfaceCloseBlocked(surfaceId) ? '' : undefined}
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
	{@const renderedLabelMode = measurement ? 'full' : labelModeFor(surfaceId)}
	{@const showInlineClose = supportsInlineClose(surfaceId) && renderedLabelMode !== 'icon-only'}
	<div
		class={tabFrameClass(renderedLabelMode)}
		style:height={`${titlebarMetrics.controlSizePx}px`}
		style:width={iconOnlyWidth(renderedLabelMode)}
		style:min-width={tabMinimumWidth(renderedLabelMode, showInlineClose)}
		data-window-tab-measure-id={measurement ? surfaceId : undefined}
	>
		{#if measurement || singleTabMenuSurfaceId || !hasContextMenu(surfaceId)}
			{@render tabButton(surfaceId, measurement, {})}
		{:else}
			<WorkspaceWindowMenuRoot
				root={ContextMenu}
				open={tabMenuTarget?.surfaceId === surfaceId}
				onOpenChange={(open) => handleTabMenuOpenChange(surfaceId, open)}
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
		data-workspace-tab-label-mode={labelMode}
		ondragover={(event) => dnd.handleTabListDragOver(windowId, event)}
		ondrop={(event) => void commitTabDrop(null, event)}
	>
		{#each displayedSurfaceIds as surfaceId (surfaceId)}
			{@render tab(surfaceId)}
		{/each}
	</div>
{/snippet}

{#if singleTabMenuSurfaceId}
	<WorkspaceWindowMenuRoot
		root={ContextMenu}
		bind:open={singleTabMenuOpen}
		onOpenChange={handleSingleTabMenuOpenChange}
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
			surfaceId={singleTabMenuSurfaceId}
			{hiddenSurfaceIds}
			{labelFor}
			{onSelect}
			{surfaceMenuItems}
			onContextMenuCloseAutoFocus={restoreSingleTabMenuFocus}
			onContextMenuInteractOutside={handleSingleTabMenuInteractOutside}
			onContextMenuKeydownCapture={handleSingleTabMenuKeydown}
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
