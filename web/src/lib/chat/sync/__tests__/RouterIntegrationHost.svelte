<script lang="ts">
	import { untrack } from 'svelte';
	import { createEventRouter } from '../router.svelte';
	import type { ChatSyncPorts } from '../ports.js';
	import type { ConversationEvents } from '../conversation-events.js';

	let { stream, stores }: { stream: ConversationEvents; stores: ChatSyncPorts } = $props();

	untrack(() => createEventRouter(stream, stores));
</script>
