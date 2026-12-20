<script lang="ts">
	import type { SidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';

	let {
		onChatSelect,
		onShowWorkflows,
		projection,
		workflowControls,
	}: {
		onChatSelect: (chatId: string) => void;
		onShowWorkflows?: () => void;
		projection?: SidebarChatListProjection;
		workflowControls?: SidebarWorkflowControls;
	} = $props();

	function selectedWorkflowKeys(value: SidebarChatListProjection): string {
		return value.rowModel.rows
			.filter((row) => row.type === 'workflow-run' && row.selected)
			.map((row) => row.key)
			.join(',');
	}
</script>

<button type="button" onclick={() => onChatSelect('chat-test')}>Select test chat</button>
{#if onShowWorkflows}
	<button type="button" onclick={onShowWorkflows}>Show Workflows</button>
{/if}
{#if projection}
	<div
		data-testid="sidebar-projection"
		data-row-keys={projection.rowModel.rows.map((row) => row.key).join(',')}
		data-visible-chat-ids={projection.rowModel.visibleChatIds.join(',')}
		data-actionable-chat-ids={projection.rowModel.actionableChatIds.join(',')}
		data-selected-workflow-keys={selectedWorkflowKeys(projection)}
	></div>
{/if}
{#if workflowControls}
	<div
		data-testid="sidebar-workflow-controls"
		data-loading={workflowControls.loading ? 'true' : 'false'}
		data-failed={workflowControls.failed ? 'true' : 'false'}
		data-ownership-pending={workflowControls.ownershipPending ? 'true' : 'false'}
		data-stale={workflowControls.stale ? 'true' : 'false'}
	>
		<button type="button" onclick={() => workflowControls.openRun('run-a')}>Open run run-a</button>
		<button type="button" onclick={() => workflowControls.openChat('chat-test')}>
			Open workflow chat
		</button>
		<button type="button" onclick={() => workflowControls.openChat('chat-nested')}>
			Open nested workflow chat
		</button>
		<button type="button" onclick={() => workflowControls.retry()}>Retry workflow sidebar</button>
	</div>
{/if}
