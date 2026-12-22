<script lang="ts">
	import { runActions, type Confirmation } from './sidebar-run-confirmation';
	import WorkflowConfirmDialog from '../workflows/WorkflowConfirmDialog.svelte';
	import SidebarRunDetailsDialog from './SidebarRunDetailsDialog.svelte';
	import { getNotifications } from '$lib/context';
	import { archiveWorkflowRun, stopWorkflowRun, deleteWorkflowRun } from '$lib/api/workflows';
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
	const membershipChanged = $derived.by(() => {
		if (!run || confirmation?.action !== 'branch') return false;
		const { chats } = confirmation;
		return chats.size !== run.ownedChatIds.length || run.ownedChatIds.some((id) => !chats.has(id));
	});
	const confirmationBlocked = $derived(
		!run ||
			!confirmation ||
			!runActions(run)[confirmation.action] ||
			(confirmation.action === 'branch' && membershipChanged),
	);
	const labels = $derived({
		archive: [m.workflow_archive(), m.workflow_archive_description()],
		stop: [m.workflow_stop(), m.workflow_stop_description()],
		delete: [m.sidebar_run_delete(), m.sidebar_run_keep_children()],
		branch: [m.sidebar_run_delete_branch(), m.sidebar_run_remove_children()],
	});

	async function apply(): Promise<boolean> {
		if (!confirmation || confirmationBlocked) return false;
		const { action, command, chats } = confirmation;
		try {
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
			return true;
		} catch (error) {
			if (action === 'branch') onclose();
			notifications.error(error instanceof Error ? error.message : m.sidebar_run_error());
			return false;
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
{:else}
	<WorkflowConfirmDialog
		title={labels[request.action][0]}
		description={labels[request.action][1]}
		confirmLabel={labels[request.action][0]}
		destructive={request.action !== 'archive'}
		confirmDisabled={confirmationBlocked}
		onconfirm={apply}
		{onclose}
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
