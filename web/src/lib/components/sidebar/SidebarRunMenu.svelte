<script lang="ts">
	import { createRandomId } from '$lib/utils/random-id.js';
	import { menuTriggerClass, mobileMenuTriggerClass, menuAnchorClass } from './sidebar-row-menu';
	import { cn } from '$lib/utils/cn';
	import EllipsisVertical from '@lucide/svelte/icons/ellipsis-vertical';
	import SidebarBranchMenuItem from './SidebarBranchMenuItem.svelte';
	import {
		DropdownMenu,
		DropdownMenuTrigger,
		DropdownMenuContent,
		DropdownMenuItem,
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
		onMoveUp,
		onMoveDown,
	}: {
		row: SidebarVirtualWorkflowRunRow;
		isMobile: boolean;
		hasAdditionalLines: boolean;
		controls: SidebarWorkflowControls;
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
		if (action === 'branch') {
			for (const id of run.ownedChatIds)
				chats.set(id, controls.chatTitle(id).trim() || m.sidebar_chats_unnamed());
			if (!chats.size) return;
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
	let retainMenuContent = $state(false);
</script>

<div
	class={isMobile
		? 'flex self-stretch'
		: cn(
				'absolute z-20',
				menuAnchorClass,
				hasAdditionalLines ? 'top-1' : 'top-1/2 -translate-y-1/2',
			)}
>
	<DropdownMenu
		bind:open={menuOpen}
		onOpenChange={(open) => {
			if (open) retainMenuContent = true;
		}}
		onOpenChangeComplete={(open) => {
			if (!open && !menuOpen) retainMenuContent = false;
		}}
	>
		<DropdownMenuTrigger
			bind:ref={menuTrigger}
			class={isMobile ? mobileMenuTriggerClass : menuTriggerClass}
			data-sidebar-touch-drag-ignore
			data-sidebar-run-menu={run.runId}
			aria-label={m.sidebar_run_menu({ name: run.name })}
			disabled={busy}
			><EllipsisVertical class={isMobile ? 'size-4' : 'size-3.5'} /></DropdownMenuTrigger
		>
		{#if isMobile || menuOpen || retainMenuContent}
			<DropdownMenuContent align="end" getFocusReturnTarget={() => menuTrigger}>
				<SidebarBranchMenuItem
					delegatedChatsCollapsed={row.sortable.branch || row.collapsible
						? row.isCollapsed
						: undefined}
					onToggleDelegatedChats={row.collapsible ? () => controls.toggle(row.key) : undefined}
				/>
				{#if !run.isArchived}<DropdownMenuItem onclick={() => void pin()}
						>{run.isPinned ? m.sidebar_chats_unpin() : m.sidebar_chats_pin()}</DropdownMenuItem
					>{/if}
				{#if onMoveUp}<DropdownMenuItem onclick={onMoveUp}>{m.sidebar_move_up()}</DropdownMenuItem
					>{/if}
				{#if onMoveDown}<DropdownMenuItem onclick={onMoveDown}
						>{m.sidebar_move_down()}</DropdownMenuItem
					>{/if}
				<DropdownMenuItem onclick={openDetails} data-sidebar-run-details-action={run.runId}>
					<Info />
					{m.sidebar_chats_details()}
				</DropdownMenuItem>
				{#if actions.stop}
					<DropdownMenuItem onclick={() => openConfirmation('stop')}
						>{m.workflow_stop()}</DropdownMenuItem
					>
				{/if}
				{#if actions.archive}
					<DropdownMenuItem onclick={() => openConfirmation('archive')}
						>{m.workflow_archive()}</DropdownMenuItem
					>
				{/if}
				{#if actions.delete}
					<DropdownMenuItem onclick={() => openConfirmation('delete')}
						>{m.sidebar_run_delete()}</DropdownMenuItem
					>
					{#if actions.branch}<DropdownMenuItem onclick={() => openConfirmation('branch')}
							>{m.sidebar_run_delete_branch()}</DropdownMenuItem
						>{/if}
				{/if}
			</DropdownMenuContent>
		{/if}
	</DropdownMenu>
</div>
