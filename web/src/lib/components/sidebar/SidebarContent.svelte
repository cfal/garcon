<script lang="ts">
	import type { SidebarRowActions } from './sidebar-row-actions.js';
	import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
	import { untrack } from 'svelte';
	import { ScrollArea } from '$lib/components/ui/scroll-area';
	import SidebarChatList from './SidebarChatList.svelte';
	import SidebarWorkflowFilterChips from './SidebarWorkflowFilterChips.svelte';
	import SidebarBackToTop from './SidebarBackToTop.svelte';
	import { shouldShowSidebarBackToTop } from './sidebar-back-to-top';
	import * as m from '$lib/paraglide/messages.js';
	import type { SidebarChatListProjection } from '../../sidebar/display/sidebar-row-model';
	import type { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import {
		DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
		type SidebarDisplayOptions,
	} from '../../sidebar/display/sidebar-display-options';
	import { registerNativeWorkspaceScrollRegion } from '$lib/workspace/workspace-scroll-region.js';
	import type { WorkspaceSplitAdmissions } from '$lib/workspace/window-geometry-policy.js';

	interface SidebarContentProps {
		actions: SidebarRowActions;
		reorder: SidebarOrderController;
		projection: SidebarChatListProjection;
		workflowControls?: SidebarWorkflowControls;
		selectedChatId: string | null;
		isLoading: boolean;
		isMobile?: boolean;
		currentTime: Date;
		searchFilter: string;
		onNewChat?: () => void;
		isMultiSelectMode?: boolean;
		isMultiSelected?: (chatId: string) => boolean;
		displayOptions?: SidebarDisplayOptions;
		onToggleProjectCollapsed?: (projectKey: string) => void;
		onNewProjectChat?: (project: NewChatProjectTarget) => void;
		newWindowEdges: WorkspaceSplitAdmissions;
	}

	let {
		actions,
		reorder,
		projection,
		workflowControls,
		selectedChatId,
		isLoading,
		isMobile = false,
		currentTime,
		searchFilter,
		onNewChat,
		isMultiSelectMode,
		isMultiSelected,
		displayOptions = DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
		onToggleProjectCollapsed,
		onNewProjectChat,
		newWindowEdges,
	}: SidebarContentProps = $props();

	let viewportRef = $state<HTMLElement | null>(null);
	let measuredViewport = $state<HTMLElement | null>(null);
	let viewportHeight = $state(0);
	let showBackToTop = $state(false);

	$effect(() => {
		const viewport = viewportRef;
		if (!viewport) return;
		return registerNativeWorkspaceScrollRegion(viewport, 'primary');
	});

	$effect(() => {
		const viewport = viewportRef;
		if (!viewport) {
			measuredViewport = null;
			showBackToTop = false;
			return;
		}
		const updateViewport = () => {
			if (viewportRef !== viewport) return;
			const height = viewport.clientHeight;
			viewportHeight = height;
			const nextVisible = shouldShowSidebarBackToTop({
				scrollTop: viewport.scrollTop,
				viewportHeight: height,
				currentlyVisible: showBackToTop,
			});
			if (nextVisible === showBackToTop) return;
			if (
				!nextVisible &&
				viewport.ownerDocument.activeElement?.closest('[data-sidebar-back-to-top]')
			) {
				viewport.focus({ preventScroll: true });
			}
			showBackToTop = nextVisible;
		};

		untrack(updateViewport);
		measuredViewport = viewport;
		viewport.addEventListener('scroll', updateViewport, { passive: true });
		const resizeObserver =
			typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(updateViewport);
		resizeObserver?.observe(viewport);
		return () => {
			viewport.removeEventListener('scroll', updateViewport);
			resizeObserver?.disconnect();
		};
	});

	function scrollBackToTop(): void {
		const viewport = viewportRef;
		if (!viewport) return;
		viewport.scrollTo({ top: 0, behavior: 'auto' });
		viewport.focus({ preventScroll: true });
	}
</script>

{#snippet backToTopOverlay()}
	{#if showBackToTop}
		<SidebarBackToTop {isMobile} onActivate={scrollBackToTop} />
	{/if}
{/snippet}

{#if workflowControls}
	<div
		data-slot="sidebar-workflow-filter-bar"
		class="flex-shrink-0 border-b border-border/60 bg-card px-2 py-1.5"
	>
		<SidebarWorkflowFilterChips controls={workflowControls} />
	</div>
{/if}

<ScrollArea
	bind:viewportRef
	class="flex-1 overflow-y-auto overscroll-contain"
	scrollbarYClasses="w-1.5"
	viewportAttributes={{
		tabindex: -1,
		role: 'region',
		'aria-label': m.sidebar_chats_region(),
	}}
	overlay={backToTopOverlay}
>
	<SidebarChatList
		{viewportRef}
		viewportHeight={measuredViewport === viewportRef ? viewportHeight : 0}
		{projection}
		{workflowControls}
		{selectedChatId}
		{isLoading}
		{isMobile}
		{currentTime}
		{searchFilter}
		{onNewChat}
		{isMultiSelectMode}
		{isMultiSelected}
		{displayOptions}
		{onToggleProjectCollapsed}
		{onNewProjectChat}
		{actions}
		{newWindowEdges}
		{reorder}
	/>
</ScrollArea>
