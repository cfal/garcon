<script lang="ts">
	import { runActions, type Confirmation } from './sidebar-run-confirmation';
	import WorkflowConfirmDialog from '../workflows/WorkflowConfirmDialog.svelte';
	import SidebarRunDetailsDialog from './SidebarRunDetailsDialog.svelte';
	import SidebarRunRenameDialog from './SidebarRunRenameDialog.svelte';
	import { getNotifications } from '$lib/context';
	import { archiveWorkflowRun, deleteWorkflowRun, renameWorkflowRun } from '$lib/api/workflows';
	import type { WorkflowRunCommand } from '$shared/workflow-types';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import * as m from '$lib/paraglide/messages.js';

	let {
		request,
		controls,
		onclose,
	}: { request: Confirmation; controls: SidebarWorkflowControls; onclose: () => void } = $props();
	const notifications = getNotifications();
	const confirmation = $derived(request.action === 'details' ? null : request);
	const run = $derived(
		confirmation === null
			? undefined
			: controls.runs.find((candidate) => candidate.runId === confirmation.command.runId),
	);
	let staleRequestId = $state<string | null>(null);
	const requestId = $derived(confirmation?.command.requestId ?? null);
	const ownershipMismatch = $derived.by(() => {
		if (confirmation?.action !== 'delete' || !controls.runsAvailable) return false;
		if (!run) return true;
		const { chats } = confirmation;
		return chats.size !== run.ownedChatIds.length || run.ownedChatIds.some((id) => !chats.has(id));
	});
	$effect(() => {
		if (ownershipMismatch && requestId !== null && staleRequestId !== requestId) {
			staleRequestId = requestId;
		}
	});
	const membershipChanged = $derived(
		ownershipMismatch || (requestId !== null && staleRequestId === requestId),
	);
	const confirmationBlocked = $derived(
		!run ||
			!confirmation ||
			!runActions(run)[confirmation.action] ||
			(confirmation.action === 'delete' && membershipChanged),
	);
	const labels = $derived({
		archive: {
			title: m.workflow_archive(),
			description: m.workflow_archive_description(),
			confirm: m.workflow_archive(),
		},
		delete: {
			title: m.sidebar_run_delete(),
			description: m.sidebar_run_remove_children(),
			confirm: m.sidebar_tooltips_delete_chat(),
		},
	});

	async function apply(): Promise<boolean> {
		if (!confirmation || confirmationBlocked) return false;
		const { action, command, chats } = confirmation;
		try {
			switch (action) {
				case 'archive':
					await archiveWorkflowRun(command);
					break;
				case 'delete':
					await deleteWorkflowRun({
						runId: command.runId,
						requestId: command.requestId,
						expectedChildChatIds: Array.from(chats.keys()),
					});
					break;
			}
			return true;
		} catch (error) {
			if (action === 'delete') onclose();
			notifications.error(error instanceof Error ? error.message : m.sidebar_run_error());
			return false;
		} finally {
			controls.refresh();
		}
	}

	async function rename(command: WorkflowRunCommand, name: string): Promise<void> {
		try {
			await renameWorkflowRun({ ...command, name });
		} finally {
			controls.refresh();
		}
	}
</script>

{#if request.action === 'details'}
	<SidebarRunDetailsDialog
		runId={request.runId}
		returnFocusTo={request.returnFocusTo}
		{controls}
		{onclose}
	/>
{:else if request.action === 'rename'}
	<SidebarRunRenameDialog
		runName={request.runName}
		requestId={request.command.requestId}
		blocked={confirmationBlocked}
		onconfirm={(name, requestId) => rename({ ...request.command, requestId }, name)}
		{onclose}
	/>
{:else}
	<WorkflowConfirmDialog
		title={labels[request.action].title}
		description={request.action === 'delete' && request.chats.size === 0
			? m.sidebar_run_delete_leaf_description()
			: labels[request.action].description}
		confirmLabel={labels[request.action].confirm}
		destructive={request.action === 'delete'}
		confirmDisabled={confirmationBlocked}
		onconfirm={apply}
		{onclose}
	>
		{#if request.action === 'delete'}
			<div class="min-w-0 space-y-2 text-sm">
				<div class="break-words font-medium [overflow-wrap:anywhere]">
					<bdi>{request.runName}</bdi>
				</div>
				<div class="text-xs text-muted-foreground">{request.command.runId}</div>
				{#if request.chats.size > 0}
					{@const listLabel = m.sidebar_run_owned_count({ count: request.chats.size })}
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
				{/if}
				{#if membershipChanged}<p role="alert" class="text-status-error-foreground">
						{m.sidebar_run_membership_changed()}
					</p>{/if}
			</div>
		{/if}
	</WorkflowConfirmDialog>
{/if}
