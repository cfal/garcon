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

	function collapsedWorkflowKeys(value: SidebarChatListProjection): string {
		return value.rowModel.rows
			.filter(
				(row) =>
					(row.type === 'workflow-run' ||
						row.type === 'workflow-group' ||
						row.type === 'workflow-band') &&
					row.isCollapsed,
			)
			.map((row) => row.key)
			.join(',');
	}

	function selectedWorkflowKeys(value: SidebarChatListProjection): string {
		return value.rowModel.rows
			.filter(
				(row) =>
					(row.type === 'workflow-run' || row.type === 'workflow-group') && row.selected,
			)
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
		data-collapsed-workflow-keys={collapsedWorkflowKeys(projection)}
		data-selected-workflow-keys={selectedWorkflowKeys(projection)}
	></div>
{/if}
{#if workflowControls}
	<div
		data-testid="sidebar-workflow-controls"
		data-filter={workflowControls.filter}
		data-loading={workflowControls.loading ? 'true' : 'false'}
		data-failed={workflowControls.failed ? 'true' : 'false'}
		data-stale={workflowControls.stale ? 'true' : 'false'}
		data-has-more-terminal={workflowControls.hasMoreTerminal ? 'true' : 'false'}
	>
		<button type="button" onclick={() => workflowControls.setFilter('all')}>Filter all</button>
		<button type="button" onclick={() => workflowControls.setFilter('chats')}>Filter chats</button>
		<button type="button" onclick={() => workflowControls.setFilter('workflows')}>
			Filter workflows
		</button>
		<button type="button" onclick={() => workflowControls.toggle('workflow-band')}>
			Toggle workflow band
		</button>
		<button type="button" onclick={() => workflowControls.toggle('run:run-a')}>
			Toggle run run-a
		</button>
		<button type="button" onclick={() => workflowControls.openRun('run-a')}>Open run run-a</button>
		<button type="button" onclick={() => workflowControls.openChat('chat-test')}>
			Open workflow chat
		</button>
		<button type="button" onclick={() => workflowControls.openChat('chat-nested')}>
			Open nested workflow chat
		</button>
		<button type="button" onclick={() => workflowControls.openLibrary()}>
			Open workflow library
		</button>
		<button type="button" onclick={() => workflowControls.retry()}>Retry workflow sidebar</button>
	</div>
{/if}
