<script lang="ts">
	import type { TicketActor } from '$shared/tickets';
	import type { TicketChatSummary } from './ticket-presentation.js';
	import TicketChatReference from './TicketChatReference.svelte';
	import TicketExecutorReference from './TicketExecutorReference.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import MessageSlot from '$lib/components/shared/MessageSlot.svelte';
	let {
		actor,
		chats,
		username,
		onOpenChat,
	}: {
		actor: TicketActor;
		chats: readonly TicketChatSummary[];
		username: string;
		onOpenChat: (id: string) => void;
	} = $props();
</script>

<span class="ticket-actor">
	{#if actor.kind === 'chat'}
		<TicketChatReference chatId={actor.chatId} {chats} {onOpenChat} />
	{:else}
		{#if actor.kind === 'executor'}<TicketExecutorReference executorId={actor.executorId} />
		{:else}{actor.username === username ? m.tickets_you() : actor.username}{/if}
		{#if actor.declaredChatId}
			· <MessageSlot message={(chat) => m.tickets_declared({ chat })}>
				<TicketChatReference chatId={actor.declaredChatId} {chats} {onOpenChat} />
			</MessageSlot>{/if}
	{/if}
</span>
