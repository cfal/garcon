<script lang="ts">
	import type { GarconScriptUpdateMessage } from '$shared/chat-types';
	import ChatEventCard from './ChatEventCard.svelte';
	import GarconScriptUpdateSummary from './GarconScriptUpdateSummary.svelte';

	let { update }: { update: GarconScriptUpdateMessage } = $props();

	const variant = $derived(
		update.status === 'ok' ? 'neutral' : update.status === 'error' ? 'error' : 'warning',
	);
</script>

<ChatEventCard {variant} compact>
	{#snippet body()}
		<GarconScriptUpdateSummary {update} />
	{/snippet}
</ChatEventCard>
