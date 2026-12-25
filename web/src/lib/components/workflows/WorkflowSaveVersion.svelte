<script lang="ts">
	import type { WorkflowApproval } from '$shared/script-permissions';
	import { getMinuteClock } from '$lib/context';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp.js';
	import WorkflowSavingChat from './WorkflowSavingChat.svelte';

	let { version }: { version: NonNullable<WorkflowApproval['version']> } = $props();
	const clock = getMinuteClock();
	const time = $derived(formatRelativeTimestamp(version.savedAt, clock.currentTime));
</script>

<p class="mt-1 text-sm">
	Version {version.revision}, saved <time datetime={version.savedAt} title={time?.tooltip}>{time?.label}</time>
	{#if version.savedByChatId}
		by <WorkflowSavingChat id={version.savedByChatId} />
	{:else}
		in the browser
	{/if}
</p>
