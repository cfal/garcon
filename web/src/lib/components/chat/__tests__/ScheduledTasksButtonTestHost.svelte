<script lang="ts">
	import { getScheduledPrompts } from '$lib/context';
	import ScheduledTasksButton from '../ScheduledTasksButton.svelte';

	const prompts = getScheduledPrompts();
	const counts = $derived(prompts.countsByChatId.get('a'));
</script>

{#if counts}
	<ScheduledTasksButton chatId="a" totalCount={counts.total} enabledCount={counts.enabled} draft={false} isMobile={false} />
{/if}
