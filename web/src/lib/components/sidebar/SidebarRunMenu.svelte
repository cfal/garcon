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
	import WorkflowConfirmDialog from '../workflows/WorkflowConfirmDialog.svelte';
	import { getNotifications } from '$lib/context';
	import { togglePinned } from '$lib/api/chats';
	import { archiveWorkflowRun, stopWorkflowRun, deleteWorkflowRun } from '$lib/api/workflows';
	import type { WorkflowRunCommand } from '$shared/workflow-types';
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
	type Action = 'archive' | 'stop' | 'delete' | 'branch';
	interface Confirmation {
		action: Action;
		command: WorkflowRunCommand;
		runName: string;
		chats: ReadonlyMap<string, string>;
	}
	let pending = $state.raw<Confirmation | null>(null);
	const membershipChanged = $derived.by(() => {
		if (pending?.action !== 'branch') return false;
		const { chats } = pending;
		return chats.size !== run.ownedChatIds.length || run.ownedChatIds.some((id) => !chats.has(id));
	});
	const confirmationBlocked = $derived(
		controls.stale ||
			(pending?.action === 'branch' && (controls.ownershipPending || membershipChanged)),
	);
	let busy = $state(false);
	const active = $derived(['running', 'needs-attention', 'awaiting-decision'].includes(run.status));
	const canArchive = $derived(
		!active &&
			!run.isArchived &&
			(run.status === 'abandoned' ? run.attention.running === 0 : !run.hasUnresolvedAttempts),
	);
	const canDelete = $derived(!active && !run.hasUnresolvedAttempts);
	const labels = $derived({
		archive: [m.workflow_archive(), m.workflow_archive_description()],
		stop: [m.workflow_stop(), m.workflow_stop_description()],
		delete: [m.sidebar_run_delete(), m.sidebar_run_keep_children()],
		branch: [m.sidebar_run_delete_branch(), m.sidebar_run_remove_children()],
	});
	function openConfirmation(action: Action): void {
		const chats = new Map<string, string>();
		if (action === 'branch') {
			for (const id of run.ownedChatIds)
				chats.set(id, controls.chatTitle(id).trim() || m.sidebar_chats_unnamed());
			if (!chats.size) return;
		}
		pending = {
			action,
			command: { runId: run.runId, requestId: createRandomId() },
			runName: run.name,
			chats,
		};
	}
	async function apply(request: Confirmation | 'pin'): Promise<boolean> {
		if (busy || controls.stale) return false;
		if (request !== 'pin') {
			if (request !== pending || request.command.runId !== run.runId || confirmationBlocked)
				return false;
			if (request.action === 'archive' && !canArchive) return false;
			if ((request.action === 'delete' || request.action === 'branch') && !canDelete) return false;
		}
		busy = true;
		let refreshHistory = request !== 'pin';
		try {
			if (request === 'pin') await togglePinned(run.runId);
			else {
				const { action, command, chats } = request;
				switch (action) {
					case 'archive':
						await archiveWorkflowRun(command);
						break;
					case 'stop':
						await stopWorkflowRun(command);
						break;
					case 'delete':
						await deleteWorkflowRun({ ...command, deleteChildChats: false });
						break;
					case 'branch':
						await deleteWorkflowRun({
							...command,
							deleteChildChats: true,
							expectedChildChatIds: Array.from(chats.keys()),
						});
						break;
				}
			}
			return true;
		} catch (error) {
			refreshHistory = true;
			if (request !== 'pin' && request.action === 'branch' && pending === request) pending = null;
			notifications.error(error instanceof Error ? error.message : m.sidebar_run_error());
			return false;
		} finally {
			busy = false;
			if (refreshHistory) controls.retry();
		}
	}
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
	<DropdownMenu>
		<DropdownMenuTrigger
			bind:ref={menuTrigger}
			class={isMobile ? mobileMenuTriggerClass : menuTriggerClass}
			data-sidebar-touch-drag-ignore
			data-sidebar-run-menu={run.runId}
			aria-label={m.sidebar_run_menu({ name: run.name })}
			disabled={busy || controls.stale}
			><EllipsisVertical class={isMobile ? 'size-4' : 'size-3.5'} /></DropdownMenuTrigger
		>
		<DropdownMenuContent align="end" getFocusReturnTarget={() => menuTrigger}>
			<SidebarBranchMenuItem
				delegatedChatsCollapsed={row.sortable.branch || row.collapsible
					? row.isCollapsed
					: undefined}
				onToggleDelegatedChats={row.collapsible ? () => controls.toggle(row.key) : undefined}
			/>
			{#if !run.isArchived}<DropdownMenuItem onclick={() => void apply('pin')}
					>{run.isPinned ? m.sidebar_chats_unpin() : m.sidebar_chats_pin()}</DropdownMenuItem
				>{/if}
			{#if onMoveUp}<DropdownMenuItem onclick={onMoveUp}>{m.sidebar_move_up()}</DropdownMenuItem
				>{/if}
			{#if onMoveDown}<DropdownMenuItem onclick={onMoveDown}
					>{m.sidebar_move_down()}</DropdownMenuItem
				>{/if}
			{#if active}
				<DropdownMenuItem onclick={() => openConfirmation('stop')}
					>{labels.stop[0]}</DropdownMenuItem
				>
			{/if}
			{#if canArchive}
				<DropdownMenuItem onclick={() => openConfirmation('archive')}
					>{labels.archive[0]}</DropdownMenuItem
				>
			{/if}
			{#if canDelete}
				<DropdownMenuItem onclick={() => openConfirmation('delete')}
					>{labels.delete[0]}</DropdownMenuItem
				>
				{#if run.ownedChatIds.length}<DropdownMenuItem onclick={() => openConfirmation('branch')}
						>{labels.branch[0]}</DropdownMenuItem
					>{/if}
			{/if}
		</DropdownMenuContent>
	</DropdownMenu>
</div>
{#if pending && pending.command.runId === run.runId}
	{@const request = pending}
	<WorkflowConfirmDialog
		title={labels[request.action][0]}
		description={labels[request.action][1]}
		confirmLabel={labels[request.action][0]}
		destructive={request.action !== 'archive'}
		confirmDisabled={confirmationBlocked}
		onconfirm={() => apply(request)}
		onclose={() => (pending = null)}
	>
		{#if request.action === 'branch'}
			{@const listLabel = m.sidebar_run_owned_count({ count: request.chats.size })}
			<div class="min-w-0 space-y-2 text-sm">
				<div class="break-words font-medium [overflow-wrap:anywhere]">
					<bdi>{request.runName}</bdi>
				</div>
				<div class="text-xs text-muted-foreground">{request.command.runId}</div>
				<p class="font-medium">{listLabel}</p>
				<ul
					aria-label={listLabel}
					class="max-h-[35dvh] min-w-0 divide-y overflow-y-auto overscroll-contain rounded-md border px-3"
				>
					{#each request.chats as [id, name] (id)}
						<li class="py-2">
							<bdi class="block [overflow-wrap:anywhere]">{name}</bdi>
							<span class="block break-all font-mono text-xs text-muted-foreground">{id}</span>
						</li>
					{/each}
				</ul>
				{#if membershipChanged}<p role="alert" class="text-status-error-foreground">
						{m.sidebar_run_membership_changed()}
					</p>{/if}
			</div>
		{/if}
	</WorkflowConfirmDialog>
{/if}
