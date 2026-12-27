<script lang="ts">
	import type { ChatListDock } from '$lib/layout/desktop-layout.js';
	import { cn } from '$lib/utils/cn';
	import type { ChatListLoadStatus } from '$lib/chat/sessions/chat-sessions-contract';
	import type { SidebarRowActions } from './sidebar-row-actions.js';
	import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
	import { onDestroy, untrack } from 'svelte';
	import { RetryButtonState } from '$lib/components/shared/retry-button-state.svelte.js';
	import { ScrollArea } from '$lib/components/ui/scroll-area';
	import { Button } from '$lib/components/ui/button';
	import SidebarChatList from './SidebarChatList.svelte';
	import SidebarBackToTop from './SidebarBackToTop.svelte';
	import SidebarWorkflowRunsNotice from './SidebarWorkflowRunsNotice.svelte';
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
		chatListStatus: ChatListLoadStatus;
		chatListError: string | null;
		onRetry: () => Promise<void> | void;
		dockSide?: ChatListDock;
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
		chatListStatus,
		chatListError,
		onRetry,
		dockSide = 'left',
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

	let scrollContainerRef = $state<HTMLDivElement | null>(null);
	let isSidebarDragging = $state(false);
	let viewportRef = $state<HTMLElement | null>(null);
	let measuredViewport = $state<HTMLElement | null>(null);
	let viewportHeight = $state(0);
	let showBackToTop = $state(false);
	let hasVisibleRows = $derived(projection.rowModel.rows.length > 0);
	const retryState = new RetryButtonState();
	$effect(() => retryState.sync(isLoading));
	onDestroy(() => retryState.destroy());

	let hasListError = $derived(chatListStatus === 'error' || chatListError !== null);
	let runsUnavailable = $derived(workflowControls?.runsAvailable === false);
	let listErrorMessage = $derived(
		chatListError?.trim() ? chatListError : m.notifications_refresh_chats_failed(),
	);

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
	{#if showBackToTop && !isSidebarDragging}
		<SidebarBackToTop {isMobile} onActivate={scrollBackToTop} />
	{/if}
{/snippet}

{#if runsUnavailable}
	<SidebarWorkflowRunsNotice />
{/if}

{#if hasListError && hasVisibleRows}
	<div
		class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-card px-3 py-2 text-sm"
		role="alert"
		data-slot="sidebar-list-status"
		data-sidebar-list-status="failed"
	>
		<span class="min-w-0 flex-1 text-destructive">{listErrorMessage}</span>
		<Button
			variant="outline"
			size="sm"
			class="shrink-0"
			disabled={retryState.coolingDown}
			aria-busy={isLoading ? 'true' : undefined}
			data-sidebar-list-retry
			onclick={() => retryState.trigger(onRetry)}
		>
			{isLoading ? m.common_retrying() : m.common_retry()}
		</Button>
	</div>
{/if}

<ScrollArea
	bind:ref={scrollContainerRef}
	bind:viewportRef
	class="flex-1 overflow-y-auto overscroll-contain"
	scrollbarYClasses={cn('w-1.5', isSidebarDragging && 'pointer-events-none')}
	viewportAttributes={{
		tabindex: -1,
		role: 'region',
		'aria-label': m.sidebar_chats_region(),
	}}
	overlay={backToTopOverlay}
>
	<SidebarChatList
		{viewportRef}
		{dockSide}
		{scrollContainerRef}
		onDraggingChange={(dragging) => (isSidebarDragging = dragging)}
		viewportHeight={measuredViewport === viewportRef ? viewportHeight : 0}
		{projection}
		{workflowControls}
		{selectedChatId}
		{isLoading}
		{chatListStatus}
		{chatListError}
		{onRetry}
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
