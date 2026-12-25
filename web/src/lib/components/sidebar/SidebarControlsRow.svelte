<script lang="ts">
	import { MediaQuery } from 'svelte/reactivity';
	import * as m from '$lib/paraglide/messages.js';
	import { Button } from '$lib/components/ui/button';
	import {
		DropdownMenu,
		DropdownMenuCheckboxItem,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
		DropdownMenuSub,
		DropdownMenuSubContent,
		DropdownMenuSubTrigger,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import MessageSquarePlus from '@lucide/svelte/icons/message-square-plus';
	import Search from '@lucide/svelte/icons/search';
	import PanelLeft from '@lucide/svelte/icons/panel-left';
	import Settings from '@lucide/svelte/icons/settings';
	import CalendarClock from '@lucide/svelte/icons/calendar-clock';
	import Braces from '@lucide/svelte/icons/braces';
	import ChartSpline from '@lucide/svelte/icons/chart-spline';
	import FileText from '@lucide/svelte/icons/file-text';
	import Workflow from '@lucide/svelte/icons/workflow';
	import EllipsisVertical from '@lucide/svelte/icons/ellipsis-vertical';
	import SquareCheck from '@lucide/svelte/icons/square-check';
	import PanelsTopLeft from '@lucide/svelte/icons/panels-top-left';
	import ArrowUpDown from '@lucide/svelte/icons/arrow-up-down';
	import Clock from '@lucide/svelte/icons/clock';
	import History from '@lucide/svelte/icons/history';
	import type { SidebarSortMode } from '$lib/sidebar/display/preference-definitions.js';
	import type { ChatOrderSortKey } from '$shared/chat-order-sort';
	import type { SavedChatSearch } from '$lib/api/settings';
	import NativeServerChooserItem from './NativeServerChooserItem.svelte';
	import NativeTitlebarItem from './NativeTitlebarItem.svelte';

	interface SidebarControlsRowProps {
		actionsHidden?: boolean;
		isLoading: boolean;
		visibleUnreadCount?: number;
		onShowDisplay?: (returnFocus: () => void) => void;
		sortMode?: SidebarSortMode;
		sidebarMenuSearches?: SavedChatSearch[];
		hasAdjacentSearchContext?: boolean;
		onOpenSearchDialog: () => void;
		onCreateChat: () => void;
		onMarkAllRead?: () => void;
		onTileWorkingChats?: () => void;
		onSetSortMode?: (mode: SidebarSortMode) => void;
		onApplySortPreset?: (sortKey: ChatOrderSortKey) => void;
		onApplySidebarMenuSearch?: (query: string) => void;
		onShowScheduledPrompts: () => void;
		onShowPreambles: () => void;
		onShowSnippets: () => void;
		onShowWorkflows: () => void;
		onShowUsage: () => void;
		onShowSettings: () => void;
	}

	let {
		actionsHidden = false,
		isLoading,
		visibleUnreadCount = 0,
		onShowDisplay,
		sortMode = 'recent',
		sidebarMenuSearches = [],
		hasAdjacentSearchContext = false,
		onOpenSearchDialog,
		onCreateChat,
		onMarkAllRead,
		onTileWorkingChats,
		onSetSortMode,
		onApplySortPreset,
		onApplySidebarMenuSearch,
		onShowScheduledPrompts,
		onShowPreambles,
		onShowSnippets,
		onShowWorkflows,
		onShowUsage,
		onShowSettings,
	}: SidebarControlsRowProps = $props();

	let buttonLabel = $derived(m.sidebar_chats_new_chat());
	let showMarkAllRead = $derived(visibleUnreadCount > 0);
	let showQuickSearchSeparator = $derived(sidebarMenuSearches.length > 0);
	let showDockDivider = $derived(!hasAdjacentSearchContext);
	const narrowViewport = new MediaQuery('(max-width: 640px)');
	let menuTrigger = $state<HTMLButtonElement | null>(null);
	let menuOpen = $state(false);
	let selectedTileAction = false;
	function handleMenuCloseFocus(event: Event): void {
		const focused = document.activeElement;
		if (
			selectedTileAction &&
			focused &&
			focused !== document.body &&
			!focused.closest('[role="menu"]')
		) {
			event.preventDefault();
		}
		selectedTileAction = false;
	}
	$effect(() => {
		if (actionsHidden) menuOpen = false;
	});
	function showDisplay(): void {
		const target = menuTrigger;
		onShowDisplay?.(() => {
			if (
				target?.isConnected &&
				(!document.activeElement || document.activeElement === document.body)
			)
				target.focus();
		});
	}
</script>

<div
	data-slot="sidebar-controls-row"
	class={`flex-shrink-0 ${showDockDivider ? 'border-b' : ''} border-border/60 bg-card px-2 py-2`}
>
	<div class="flex items-center gap-1.5">
		<button
			type="button"
			onclick={onCreateChat}
			class="@container/sidebar-create flex h-9 min-w-0 flex-1 items-center justify-center gap-2 rounded-lg border border-sidebar-border/70 bg-muted/50 px-3 text-sm font-medium text-foreground transition-colors hover:bg-background"
			aria-label={buttonLabel}
			title={buttonLabel}
		>
			<MessageSquarePlus class="h-4 w-4 shrink-0" />
			<span class="hidden truncate @min-[136px]/sidebar-create:inline">{buttonLabel}</span>
		</button>

		<Button
			variant="ghost"
			size="icon-sm"
			class="h-9 w-9 shrink-0 rounded-md border border-sidebar-border/70 bg-muted/50 text-muted-foreground hover:bg-background hover:text-foreground"
			onclick={onOpenSearchDialog}
			aria-label={m.sidebar_projects_search_placeholder()}
			title={m.sidebar_projects_search_placeholder()}
		>
			<Search class="h-4 w-4" />
		</Button>

		<DropdownMenu bind:open={menuOpen}>
			<DropdownMenuTrigger
				bind:ref={menuTrigger}
				class="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-md border border-sidebar-border/70 bg-muted/50 text-muted-foreground transition-colors hover:bg-background hover:text-foreground"
				aria-label={m.sidebar_actions_more()}
				title={m.sidebar_actions_more()}
			>
				<EllipsisVertical class="h-3.5 w-3.5" />
			</DropdownMenuTrigger>
			<DropdownMenuContent
				align="end"
				class="max-w-[calc(var(--app-width,100vw)-1rem)]"
				inert={actionsHidden}
				onCloseAutoFocus={handleMenuCloseFocus}
			>
				{#if sidebarMenuSearches.length > 0}
					{#each sidebarMenuSearches as search (search.id)}
						<DropdownMenuItem onclick={() => onApplySidebarMenuSearch?.(search.query)}>
							{search.title || search.query}
						</DropdownMenuItem>
					{/each}
				{/if}
				{#if showQuickSearchSeparator}
					<DropdownMenuSeparator />
				{/if}
				<DropdownMenuItem
					onclick={() => {
						selectedTileAction = true;
						onTileWorkingChats?.();
					}}
					disabled={!onTileWorkingChats || isLoading}
				>
					<PanelsTopLeft class="h-3.5 w-3.5" />
					{m.sidebar_chats_tile_working()}
				</DropdownMenuItem>
				<DropdownMenuItem onclick={onMarkAllRead} disabled={!showMarkAllRead || isLoading}>
					<SquareCheck class="h-3.5 w-3.5" />
					{m.sidebar_chats_mark_all_read()}
				</DropdownMenuItem>
				<DropdownMenuSeparator />
				{#if onApplySortPreset}
					<DropdownMenuSub>
						<DropdownMenuSubTrigger>
							<ArrowUpDown />
							{m.sidebar_chats_reorder()}
						</DropdownMenuSubTrigger>
						<DropdownMenuSubContent
							class="w-56 max-w-[calc(var(--app-width,100vw)-1rem)]"
							side={narrowViewport.current ? 'bottom' : undefined}
							collisionPadding={8}
						>
							<DropdownMenuItem onclick={() => onApplySortPreset?.('created')}>
								<CalendarClock />
								{m.sidebar_chats_reorder_by_creation()}
							</DropdownMenuItem>
							<DropdownMenuItem onclick={() => onApplySortPreset?.('activity')}>
								<History />
								{m.sidebar_chats_reorder_by_activity()}
							</DropdownMenuItem>
						</DropdownMenuSubContent>
					</DropdownMenuSub>
				{/if}
				<DropdownMenuCheckboxItem
					checked={sortMode === 'recent'}
					onCheckedChange={(checked) => onSetSortMode?.(checked ? 'recent' : 'manual')}
				>
					<Clock class="h-3.5 w-3.5" />
					{m.sidebar_chats_sort_by_activity()}
				</DropdownMenuCheckboxItem>
				<DropdownMenuItem onclick={showDisplay}>
					<PanelLeft class="h-3.5 w-3.5" />
					{m.sidebar_display_configure()}
				</DropdownMenuItem>
				<DropdownMenuSeparator />
				<DropdownMenuItem onclick={onShowScheduledPrompts}>
					<CalendarClock class="h-3.5 w-3.5" />
					{m.sidebar_actions_scheduled_prompts()}
				</DropdownMenuItem>
				<DropdownMenuItem onclick={onShowPreambles}>
					<FileText class="h-3.5 w-3.5" />
					{m.sidebar_actions_preambles()}
				</DropdownMenuItem>
				<DropdownMenuItem onclick={onShowSnippets}>
					<Braces class="h-3.5 w-3.5" />
					{m.snippets_title()}
				</DropdownMenuItem>
				<DropdownMenuItem onclick={onShowWorkflows}>
					<Workflow class="h-3.5 w-3.5" />
					{m.workflow_sidebar_title()}
				</DropdownMenuItem>
				<DropdownMenuItem onclick={onShowUsage}>
					<ChartSpline class="h-3.5 w-3.5" />
					{m.workspace_surface_usage()}
				</DropdownMenuItem>
				<DropdownMenuItem onclick={onShowSettings}>
					<Settings class="h-3.5 w-3.5" />
					{m.settings_title()}
				</DropdownMenuItem>
				<NativeServerChooserItem />
				<NativeTitlebarItem />
			</DropdownMenuContent>
		</DropdownMenu>
	</div>
</div>
