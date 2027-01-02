<script lang="ts">
	import type { TicketCommandOutcome } from '$shared/garcon-ticket-result';
	import { ticketCommandNoticeParts } from '$shared/ticket-command-notice';
	import ChatEventCard from './ChatEventCard.svelte';
	import TicketLink from './TicketLink.svelte';

	let {
		detail,
		onOpenTicket,
	}: {
		detail: TicketCommandOutcome;
		onOpenTicket?: (id: string) => Promise<void>;
	} = $props();
	const parts = $derived(ticketCommandNoticeParts(detail));
</script>

<ChatEventCard variant={detail.status === 'error' ? 'error' : 'info'} compact>
	{#snippet body()}
		<div
			class="typography-chat-prose text-sm whitespace-pre-wrap break-words"
			data-ticket-command={detail.command}
		>
			{#each parts as part, index (index)}
				{#if part.kind === 'ticket'}
					{#if onOpenTicket}
						<TicketLink
							id={part.ticketId}
							class="text-primary font-medium underline decoration-primary/40 underline-offset-2 hover:decoration-primary focus-visible:outline-2 focus-visible:outline-ring"
							onOpen={onOpenTicket}
						/>
					{:else}
						<span class="font-medium">{part.ticketId}</span>
					{/if}
				{:else if part.kind === 'code'}
					<code
						class="typography-chat-inline-code rounded bg-muted px-1 font-mono text-[0.9em] [overflow-wrap:anywhere]"
						>{part.text}</code
					>
				{:else}{part.text}{/if}
			{/each}
		</div>
	{/snippet}
</ChatEventCard>
