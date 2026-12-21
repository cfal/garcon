<script lang="ts">
	import { getChatSessions, getConversationUi } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { WorkflowRunSession } from '$lib/workflows/runs/workflow-run-session.svelte.js';
	import { workflowApprovalChats } from '$lib/workflows/trace/workflow-approval-chats.js';
	import { operationLabel } from './workflow-labels.js';

	let {
		session,
		openChat,
	}: {
		session: WorkflowRunSession;
		openChat: (id: string) => void;
	} = $props();

	const sessions = getChatSessions();
	const conversation = getConversationUi();
	const decisions = $derived(
		session.model.nodes.filter(
			(node) => node.capabilities.kind === 'live' && node.capabilities.canDecide,
		),
	);
	const permissions = $derived.by(() => {
		if (!session.active || session.run?.archived) return [];
		return [...workflowApprovalChats(session.model.nodes)].filter(([chatId]) => {
			const chat = sessions.byId[chatId];
			return (
				!chat?.isArchived &&
				(chat?.activityStatus === 'pending-user-action' ||
					conversation.pendingPermissionsFor(chatId).length > 0)
			);
		});
	});
</script>

{#if permissions.length || decisions.length}
	<div
		class="flex max-h-32 shrink-0 flex-wrap items-center gap-2 overflow-auto border-b border-border px-3 py-2 text-xs"
	>
		{#if permissions.length}
			<span>{m.workflow_agent_help()}</span>
			{#each permissions as [chatId, node] (chatId)}
				<button type="button" class="workflow-button" onclick={() => openChat(chatId)}>
					{m.workflow_open_chat()} · {operationLabel(node)}
				</button>
			{/each}
		{/if}
		{#if decisions.length}
			<span>{m.workflow_decision_help()}</span>
			{#each decisions as node (node.id)}
				<button
					type="button"
					class="workflow-button"
					data-workflow-decision={node.id}
					onclick={() => {
						session.setPane('trace');
						session.traceView.select(node.id);
					}}
				>
					{operationLabel(node)}
				</button>
			{/each}
		{/if}
	</div>
{/if}
