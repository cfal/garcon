<script lang="ts">
	import type { ConversationCommandsRegistry } from '../conversation-commands.svelte.js';

	let { registry }: { registry: ConversationCommandsRegistry } = $props();

	const attachment = $derived(registry.current === null ? 'none' : 'attached');
</script>

<div data-testid="attachment">{attachment}</div>
