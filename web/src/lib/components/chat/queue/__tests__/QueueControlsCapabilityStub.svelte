<script lang="ts">
	import type { QueueEntry, ChatQueueState } from '$shared/queue-state';
	import * as m from '$lib/paraglide/messages.js';

	let {
		canSteer = false,
		queue = null,
		onEdit,
	}: {
		canSteer?: boolean;
		queue?: ChatQueueState | null;
		onEdit?: (entry: QueueEntry) => void;
	} = $props();
	const firstEntry = $derived(queue?.entries[0]);
</script>

<div data-testid="queue-can-steer">{String(canSteer)}</div>
{#if firstEntry}
	<button type="button" onclick={() => onEdit?.(firstEntry)}>{m.chat_queue_edit_message()}</button>
{/if}
