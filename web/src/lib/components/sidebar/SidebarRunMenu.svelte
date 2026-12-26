<script lang="ts">
	import { createRandomId } from '$lib/utils/random-id.js';
	import {
		menuTriggerClass,
		mobileMenuTriggerClass,
		workflowMenuAnchorClass,
	} from './sidebar-row-menu';
	import { cn } from '$lib/utils/cn';
	import EllipsisVertical from '@lucide/svelte/icons/ellipsis-vertical';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import Pin from '@lucide/svelte/icons/pin';
	import Archive from '@lucide/svelte/icons/archive';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import Edit2 from '@lucide/svelte/icons/pencil';
	import SidebarBranchMenuItem from './SidebarBranchMenuItem.svelte';
	import {
		DropdownMenu,
		DropdownMenuTrigger,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
	} from '$lib/components/ui/dropdown-menu';
	import Info from '@lucide/svelte/icons/info';
	import { getRunConfirmation, runActions, type RunAction } from './sidebar-run-confirmation';
	import { getNotifications } from '$lib/context';
	import { togglePinned } from '$lib/api/chats';
	import type { SidebarVirtualWorkflowRunRow } from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import * as m from '$lib/paraglide/messages.js';

	let {
		row,
		isMobile,
		hasAdditionalLines,
		controls,
		itemEl = null,
		onMoveUp,
		onMoveDown,
	}: {
		row: SidebarVirtualWorkflowRunRow;
		isMobile: boolean;
		hasAdditionalLines: boolean;
		controls: SidebarWorkflowControls;
		itemEl?: HTMLElement | null;
		onMoveUp?: () => void;
		onMoveDown?: () => void;
	} = $props();
	const run = $derived(row.run);
	let menuTrigger = $state<HTMLButtonElement | null>(null);
	const notifications = getNotifications();
	const requestRunDialog = getRunConfirmation();
	let busy = $state(false);
	const actions = $derived(runActions(run));
	function openDetails(): void {
		requestRunDialog({ action: 'details', runId: run.runId, returnFocusTo: menuTrigger });
	}
	function openConfirmation(action: RunAction): void {
		const chats = new Map<string, string>();
		if (action === 'delete') {
			for (const id of run.ownedChatIds)
				chats.set(id, controls.chatTitle(id).trim() || m.sidebar_chats_unnamed());
		}
		requestRunDialog({
			action,
			command: { runId: run.runId, requestId: createRandomId() },
			runName: run.name,
			chats,
		});
	}
	async function pin(): Promise<void> {
		if (busy) return;
		busy = true;
		try {
			await togglePinned(run.runId);
		} catch (error) {
			notifications.error(error instanceof Error ? error.message : m.sidebar_run_error());
			controls.refresh();
		} finally {
			busy = false;
		}
	}
	let menuOpen = $state(false);
	let rightClickPos = $state<{ x: number; y: number } | null>(null);
	let isAtCursor = $derived(rightClickPos !== null);
	let retainMenuContent = $state(false);
	let menuFocusReturnTarget: HTMLButtonElement | null = null;
	const cursorAnchorStyle = $derived(
		rightClickPos ? `left:${rightClickPos.x}px;top:${rightClickPos.y}px` : '',
	);

	$effect.pre(() => {
		if (isMobile) retainMenuContent = false;
		else if (menuOpen) retainMenuContent = true;
	});

	export function handleRightClick(event: MouseEvent): void {
		if (event.defaultPrevented) return;
		if (busy) {
			event.preventDefault();
			return;
		}
		event.preventDefault();
		if (!itemEl) return;
		const rect = itemEl.getBoundingClientRect();
		menuFocusReturnTarget = null;
		rightClickPos = { x: event.clientX - rect.left, y: event.clientY - rect.top };
		menuOpen = true;
	}

	function handleMobileMenuClick(event: MouseEvent): void {
		event.stopPropagation();
		if (busy || !itemEl) return;
		const target = event.currentTarget as HTMLElement;
		const itemRect = itemEl.getBoundingClientRect();
		const btnRect = target.getBoundingClientRect();
		menuFocusReturnTarget = null;
		rightClickPos = {
			x: btnRect.left - itemRect.left,
			y: btnRect.bottom - itemRect.top,
		};
		menuOpen = true;
	}
</script>

<DropdownMenu
	bind:open={menuOpen}
	onOpenChange={(open) => {
		if (open) {
			menuFocusReturnTarget = !isMobile && !isAtCursor ? menuTrigger : null;
		} else {
			rightClickPos = null;
		}
	}}
	onOpenChangeComplete={(open) => {
		if (!open && !menuOpen) retainMenuContent = false;
	}}
>
	{#if isMobile}
		<div class="flex self-stretch">
			<button
				type="button"
				class={mobileMenuTriggerClass}
				onclick={handleMobileMenuClick}
				oncontextmenu={handleRightClick}
				data-sidebar-touch-drag-ignore
				data-sidebar-run-menu={run.runId}
				aria-label={m.sidebar_run_menu({ name: run.name })}
				aria-haspopup="menu"
				aria-expanded={menuOpen}
				data-state={menuOpen ? 'open' : 'closed'}
				disabled={busy}
			>
				<EllipsisVertical class="size-4" />
			</button>
		</div>
		{#if isAtCursor}
			<div class="absolute z-20" style={cursorAnchorStyle}>
				<DropdownMenuTrigger
					bind:ref={menuTrigger}
					class="block w-px h-px opacity-0 pointer-events-none"
					tabindex={-1}
					data-sidebar-touch-drag-ignore
					disabled={busy}
					oncontextmenu={handleRightClick}
				/>
			</div>
		{/if}
	{:else}
		<div
			class={isAtCursor
				? 'absolute z-20'
				: cn(
						'absolute z-20',
						workflowMenuAnchorClass,
						hasAdditionalLines ? 'top-1' : 'top-1/2 -translate-y-1/2',
					)}
			style={isAtCursor ? cursorAnchorStyle : undefined}
		>
			<DropdownMenuTrigger
				bind:ref={menuTrigger}
				class={isAtCursor ? 'block w-px h-px opacity-0 pointer-events-none' : menuTriggerClass}
				tabindex={isAtCursor ? -1 : 0}
				data-sidebar-touch-drag-ignore
				data-sidebar-run-menu={run.runId}
				aria-label={m.sidebar_run_menu({ name: run.name })}
				disabled={busy}
				oncontextmenu={handleRightClick}
			>
				{#if !isAtCursor}
					<EllipsisVertical class="size-3.5" />
				{/if}
			</DropdownMenuTrigger>
		</div>
	{/if}
	{#if isMobile || menuOpen || retainMenuContent}
		<DropdownMenuContent
			align={isAtCursor ? 'start' : 'end'}
			getFocusReturnTarget={() => menuFocusReturnTarget}
		>
			<SidebarBranchMenuItem
				delegatedChatsCollapsed={row.sortable.branch || row.collapsible
					? row.isCollapsed
					: undefined}
				onToggleDelegatedChats={row.collapsible ? () => controls.toggle(row.key) : undefined}
			/>
			{#if onMoveUp || onMoveDown}
				{#if onMoveUp}
					<DropdownMenuItem onclick={onMoveUp}
						><ArrowUp class="size-4" />{m.sidebar_move_up()}</DropdownMenuItem
					>
				{/if}
				{#if onMoveDown}
					<DropdownMenuItem onclick={onMoveDown}
						><ArrowDown class="size-4" />{m.sidebar_move_down()}</DropdownMenuItem
					>
				{/if}
				<DropdownMenuSeparator />
			{/if}
			{#if !run.isArchived}
				<DropdownMenuItem onSelect={() => void pin()}>
					<Pin />
					{run.isPinned ? m.sidebar_chats_unpin() : m.sidebar_chats_pin()}
				</DropdownMenuItem>
				{#if actions.archive}
					<DropdownMenuItem onclick={() => openConfirmation('archive')}>
						<Archive />
						{m.workflow_archive()}
					</DropdownMenuItem>
				{/if}
				<DropdownMenuSeparator />
			{/if}
			<DropdownMenuItem onclick={openDetails} data-sidebar-run-details-action={run.runId}>
				<Info />
				{m.sidebar_chats_details()}
			</DropdownMenuItem>
			<DropdownMenuItem
				onclick={() => openConfirmation('rename')}
				data-sidebar-run-rename-action={run.runId}
			>
				<Edit2 />
				{m.sidebar_tooltips_edit_chat_name()}
			</DropdownMenuItem>
			{#if actions.delete}
				<DropdownMenuSeparator />
				<DropdownMenuItem variant="destructive" onclick={() => openConfirmation('delete')}>
					<Trash2 />
					{m.sidebar_tooltips_delete_chat()}
				</DropdownMenuItem>
			{/if}
		</DropdownMenuContent>
	{/if}
</DropdownMenu>
