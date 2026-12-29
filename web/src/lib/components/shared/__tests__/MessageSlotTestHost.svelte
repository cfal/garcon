<script lang="ts">
	import MessageSlot from '../MessageSlot.svelte';

	let { message }: { message: (slot: string) => string } = $props();
</script>

<MessageSlot {message}><strong>value</strong></MessageSlot>
