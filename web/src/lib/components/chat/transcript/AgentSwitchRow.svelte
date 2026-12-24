<script lang="ts">

	import ArrowRightLeft from '@lucide/svelte/icons/arrow-right-left';
	import type { AgentSwitchMessage } from '$shared/chat-types';
	import ChatEventCard from './rows/ChatEventCard.svelte';
	import { agentLabelFor } from '$lib/agents/agent-labels';
	import * as m from '$lib/paraglide/messages.js';
	import { getExecutors } from '$lib/context';

	interface Props {
		message: AgentSwitchMessage;
	}

	let { message }: Props = $props();

	const executors = getExecutors();
	const crossExecutor = $derived((message.fromExecutorId ?? 'local') !== (message.toExecutorId ?? 'local'));
	const fresh = $derived(!crossExecutor && message.fromAgentId === message.toAgentId);
	const fromLabel = $derived(
		`${crossExecutor ? executors.label(message.fromExecutorId) + ' / ' : ''}${agentLabelFor(message.fromAgentId)}`,
	);
	const toLabel = $derived(
		`${crossExecutor ? executors.label(message.toExecutorId) + ' / ' : ''}${agentLabelFor(message.toAgentId)}`,
	);
</script>

<ChatEventCard variant="info" compact>
	{#snippet body()}
		<div class="flex flex-wrap items-center gap-2">
			<ArrowRightLeft class="h-4 w-4 flex-shrink-0" />
			<span
				class="text-xs font-medium"
				title={crossExecutor
					? `${message.fromExecutorId ?? 'local'} / ${message.toExecutorId ?? 'local'}`
					: undefined}
			>
				{fresh ? m.chat_session_started({ agent: toLabel }) : m.chat_message_agent_switch({ from: fromLabel, to: toLabel })}
			</span>
			{#if message.toModel}
				<span class="text-xs text-muted-foreground">({message.toModel})</span>
			{/if}
			<span class="text-xs text-muted-foreground">{fresh ? m.chat_session_detail() : m.chat_message_agent_switch_note()}</span>
		</div>
	{/snippet}
</ChatEventCard>
