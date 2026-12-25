<script lang="ts">
	import { untrack } from 'svelte';
	import { createEventRouter, type EventRouterStores } from '../router.svelte';
	import type { ConversationEvents } from '../conversation-events.js';

	let { stream, stores }: { stream: ConversationEvents; stores: EventRouterStores } = $props();

	untrack(() => createEventRouter(stream, stores));
</script>
