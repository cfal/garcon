<script lang="ts">
	import type { ChatListLoadStatus } from '$lib/chat/sessions/chat-sessions-contract';
	import type { SidebarChatListProjection } from '$lib/sidebar/display/sidebar-row-model';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';

	let {
		onChatSelect,
		onShowWorkflows,
		projection,
		workflowControls,
		chatListStatus,
		chatListError,
		onRetry,
	}: {
		onChatSelect: (chatId: string) => void;
		onShowWorkflows?: () => void;
		projection?: SidebarChatListProjection;
		workflowControls?: SidebarWorkflowControls;
		chatListStatus: ChatListLoadStatus;
		chatListError: string | null;
		onRetry: () => Promise<void> | void;
	} = $props();

	function selectedWorkflowKeys(value: SidebarChatListProjection): string {
		return value.rowModel.rows
			.filter((row) => row.type === 'workflow-run' && row.selected)
			.map((row) => row.key)
			.join(',');
	}
</script>

<button type="button" onclick={() => onChatSelect('chat-test')}>Select test chat</button>
<div
	data-testid="sidebar-list-state"
	data-status={chatListStatus}
	data-error={chatListError ?? ''}
>
	<button type="button" onclick={() => void onRetry()}>Retry chat list</button>
</div>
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
		data-run-ids={workflowControls.runs.map((run) => run.runId).join(',')}
	>
		<button type="button" onclick={() => workflowControls.openRun('run-a')}>Open run run-a</button>
		<button type="button" onclick={() => workflowControls.openChat('chat-test')}>
			Open workflow chat
		</button>
		<button type="button" onclick={() => workflowControls.openChat('chat-nested')}>
			Open nested workflow chat
		</button>
		<button type="button" onclick={() => workflowControls.refresh()}>Refresh unified sidebar</button>
	</div>
{/if}
