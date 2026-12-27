<script lang="ts">
	import type { ChatListDock } from '$lib/layout/desktop-layout.js';
	import type { ChatListLoadStatus } from '$lib/chat/sessions/chat-sessions-contract';
	import { onDestroy, onMount } from 'svelte';
	import { RetryButtonState } from '$lib/components/shared/retry-button-state.svelte.js';
	import SidebarRunDialog from './SidebarRunDialog.svelte';
	import { setRunConfirmation, type Confirmation } from './sidebar-run-confirmation';
	import { createRandomId } from '$lib/utils/random-id.js';
	import { getAppShell } from '$lib/context';
	import type { SidebarRowActions } from './sidebar-row-actions.js';
	import type { NewChatProjectTarget } from '$lib/chat/new-chat/new-chat-seed';
	import * as m from '$lib/paraglide/messages.js';
	import Search from '@lucide/svelte/icons/search';
	import MessageSquarePlus from '@lucide/svelte/icons/message-square-plus';
	import { Button } from '$lib/components/ui/button';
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
		chatListStatus: ChatListLoadStatus;
		chatListError: string | null;
		onRetry: () => Promise<void> | void;
		dockSide?: ChatListDock;
		isMobile?: boolean;
		scrollContainerRef?: HTMLElement | null;
		onDraggingChange?: (dragging: boolean) => void;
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
		chatListStatus,
		chatListError,
		onRetry,
		dockSide = 'left',
		isMobile = false,
		scrollContainerRef,
		onDraggingChange,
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
	const retryState = new RetryButtonState();
	$effect(() => retryState.sync(isLoading));
	onDestroy(() => retryState.destroy());

	let hasListError = $derived(chatListStatus === 'error' || chatListError !== null);
	let showChatsLoading = $derived((isLoading || chatListStatus === 'loading') && !hasVisibleRows && !hasListError);
	let showCombinedEmpty = $derived(isFiltered && workflowControls !== undefined);
	const appShell = getAppShell();
	let pending = $state.raw<Confirmation | null>(null);
	function requestRunDialog(request: Confirmation): void {
		if (!pending) pending = request;
	}
	setRunConfirmation(requestRunDialog);
	onMount(() =>
		appShell.onRenameRunRequested((runId) => {
			const run = workflowControls?.runs.find((candidate) => candidate.runId === runId);
			if (!run) return;
			requestRunDialog({
				action: 'rename',
				command: { runId, requestId: createRandomId() },
				runName: run.name,
				chats: new Map(),
			});
		}),
	);
</script>

{#snippet listRetry()}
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
{/snippet}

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
	{#if hasListError && !hasVisibleRows}
		<div
			class="flex h-full items-center justify-center px-4"
			role="alert"
			data-slot="sidebar-list-status"
			data-sidebar-list-status="failed"
		>
			<div class="w-full max-w-sm text-center">
				<h3 class="mb-2 text-base font-medium text-destructive">
					{m.notifications_refresh_chats_failed()}
				</h3>
				{#if chatListError}
					<p class="mb-4 break-words text-sm text-muted-foreground">{chatListError}</p>
				{/if}
				{@render listRetry()}
			</div>
		</div>
	{:else if !hasVisibleRows}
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
			{dockSide}
			{scrollContainerRef}
			{onDraggingChange}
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
