<script lang="ts">
	import SidebarRunDialog from './SidebarRunDialog.svelte';
	import { setRunConfirmation, type Confirmation } from './sidebar-run-confirmation';
	import type { SidebarRowActions } from './sidebar-row-actions.js';
	import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
	import * as m from '$lib/paraglide/messages.js';
	import Search from '@lucide/svelte/icons/search';
	import MessageSquarePlus from '@lucide/svelte/icons/message-square-plus';
	import { Button } from '$lib/components/ui/button';
	import { cn } from '$lib/utils/cn';
	import SidebarVirtualSortableChatList from './SidebarVirtualSortableChatList.svelte';
	import type { SidebarOrderController } from '$lib/sidebar/display/sidebar-order-controller.svelte';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import {
		DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
		type SidebarDisplayOptions,
	} from '../../sidebar/display/sidebar-display-options';
	import type { SidebarChatListProjection } from '../../sidebar/display/sidebar-row-model';
	import type { WorkspaceSplitAdmissions } from '$lib/workspace/window-geometry-policy.js';

	interface SidebarChatListProps {
		actions: SidebarRowActions;
		reorder: SidebarOrderController;
		viewportRef?: HTMLElement | null;
		viewportHeight: number;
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
		viewportRef = null,
		viewportHeight,
		projection,
		workflowControls,
		selectedChatId,
		isLoading,
		isMobile = false,
		currentTime,
		searchFilter,
		onNewChat,
		isMultiSelectMode = false,
		isMultiSelected,
		displayOptions = DEFAULT_SIDEBAR_DISPLAY_OPTIONS,
		onToggleProjectCollapsed,
		onNewProjectChat,
		newWindowEdges,
	}: SidebarChatListProps = $props();
	let isFiltered = $derived(searchFilter.trim().length > 0);
	let hasVisibleRows = $derived(projection.rowModel.rows.length > 0);
	let showChatsLoading = $derived(isLoading && (workflowControls === undefined || !hasVisibleRows));
	let workflowHasSnapshot = $derived(workflowControls?.hasSnapshot === true);
	let showWorkflowLoadingStatus = $derived(
		workflowControls !== undefined && workflowControls.loading && !workflowHasSnapshot,
	);
	let workflowWaitingForSnapshot = $derived(
		workflowControls !== undefined &&
			!workflowHasSnapshot &&
			!workflowControls.failed &&
			!workflowControls.loading,
	);
	let showWorkflowStatusStrip = $derived(
		workflowControls !== undefined &&
			(workflowControls.failed ||
				workflowControls.stale ||
				showWorkflowLoadingStatus ||
				workflowWaitingForSnapshot),
	);
	let showWorkflowRetry = $derived(
		workflowControls !== undefined &&
			!workflowControls.loading &&
			!workflowWaitingForSnapshot &&
			(workflowControls.failed || workflowControls.stale),
	);
	let showCombinedEmpty = $derived(
		workflowControls !== undefined && isFiltered && workflowHasSnapshot,
	);
	let pending = $state.raw<Confirmation | null>(null);
	setRunConfirmation((request) => {
		if (!pending) pending = request;
	});
</script>

{#if showChatsLoading}
	<div class="flex h-full items-center justify-center px-4">
		<div class="w-full max-w-xs text-center">
			<div
				class="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-muted md:mb-3"
			>
				<div
					class="h-6 w-6 animate-spin rounded-full border-2 border-muted-foreground border-t-transparent"
				></div>
			</div>
			<h3 class="mb-2 text-base font-medium text-foreground md:mb-1">
				{m.sidebar_chats_loading_chats()}
			</h3>
			<p class="text-sm text-muted-foreground">{m.sidebar_chats_fetching_chats()}</p>
		</div>
	</div>
{:else}
	{#if showWorkflowStatusStrip && workflowControls}
		<div
			class="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-border/60 bg-card px-2 py-1 text-[11px] text-muted-foreground"
			data-slot="sidebar-workflow-status"
			data-sidebar-workflow-status={workflowControls.failed
				? 'failed'
				: workflowWaitingForSnapshot
					? 'waiting'
					: showWorkflowLoadingStatus
						? 'loading'
						: undefined}
			data-sidebar-workflow-stale={workflowControls.stale && !workflowWaitingForSnapshot
				? 'true'
				: undefined}
		>
			<span
				class={cn('min-w-0 flex-1', workflowControls.failed ? 'text-destructive' : undefined)}
				role={workflowControls.failed ? 'alert' : 'status'}
			>
				{#if workflowControls.failed}
					{m.sidebar_workflow_filter_failed()}
				{:else if workflowWaitingForSnapshot}
					{m.sidebar_workflow_filter_waiting()}
				{:else if showWorkflowLoadingStatus}
					{m.sidebar_workflow_filter_loading()}
				{:else if workflowControls.stale}
					{m.sidebar_workflow_filter_stale()}
				{/if}
			</span>
			{#if showWorkflowRetry}
				<button
					type="button"
					class="shrink-0 rounded px-1.5 py-0.5 font-medium text-foreground underline underline-offset-2 hover:bg-sidebar-chat-item-hover-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring"
					data-sidebar-workflow-retry
					onclick={() => workflowControls?.retry()}
				>
					{m.sidebar_workflow_filter_retry()}
				</button>
			{/if}
		</div>
	{/if}
	{#if !hasVisibleRows}
		{#if showCombinedEmpty}
			<div class="px-4 py-12 text-center md:py-8">
				<div
					class="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-muted md:mb-3"
				>
					<Search class="h-6 w-6 text-muted-foreground" />
				</div>
				<h3 class="mb-2 text-base font-medium text-foreground md:mb-1">
					{m.sidebar_workflow_filter_no_matches()}
				</h3>
				<p class="text-sm text-muted-foreground">{m.sidebar_chats_try_different_search()}</p>
			</div>
		{:else if isFiltered}
			<div class="px-4 py-12 text-center md:py-8">
				<div
					class="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-muted md:mb-3"
				>
					<Search class="h-6 w-6 text-muted-foreground" />
				</div>
				<h3 class="mb-2 text-base font-medium text-foreground md:mb-1">
					{m.sidebar_chats_no_matching_chats()}
				</h3>
				<p class="text-sm text-muted-foreground">{m.sidebar_chats_try_different_search()}</p>
			</div>
		{:else}
			<div class="px-4 py-12 text-center md:py-8">
				<div
					class="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-muted md:mb-3"
				>
					<MessageSquarePlus class="h-6 w-6 text-muted-foreground" />
				</div>
				<h3 class="mb-2 text-base font-medium text-foreground md:mb-1">
					{m.sidebar_chats_no_chats()}
				</h3>
				<p class="text-sm text-muted-foreground">{m.sidebar_chats_no_chats_hint()}</p>
				{#if onNewChat}
					<Button variant="outline" size="sm" class="mt-4" onclick={onNewChat}>
						{m.sidebar_chats_new_chat()}
					</Button>
				{/if}
			</div>
		{/if}
	{:else}
		<SidebarVirtualSortableChatList
			rows={projection.rowModel.rows}
			{viewportRef}
			{viewportHeight}
			{selectedChatId}
			{currentTime}
			{isMobile}
			{isFiltered}
			{displayOptions}
			{workflowControls}
			{onToggleProjectCollapsed}
			{onNewProjectChat}
			{isMultiSelectMode}
			{isMultiSelected}
			{reorder}
			onPersistReorder={(request) => reorder.submit(request)}
			{actions}
			{newWindowEdges}
		/>
	{/if}
{/if}

{#if pending && workflowControls}
	<SidebarRunDialog
		request={pending}
		controls={workflowControls}
		onclose={() => (pending = null)}
	/>
{/if}
