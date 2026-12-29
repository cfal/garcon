<script lang="ts">
	import type { WorkflowApproval } from '$shared/script-permissions';
	import { getMinuteClock } from '$lib/context';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp.js';
	import WorkflowSavingChat from './WorkflowSavingChat.svelte';
	import MessageSlot from '$lib/components/shared/MessageSlot.svelte';
	import * as m from '$lib/paraglide/messages.js';

	let { version }: { version: NonNullable<WorkflowApproval['version']> } = $props();
	const clock = getMinuteClock();
	const time = $derived(formatRelativeTimestamp(version.savedAt, clock.currentTime));
</script>

<p class="mt-1 text-sm">
	{m.workflow_version({ revision: version.revision })} · <time datetime={version.savedAt} title={time?.tooltip}>{time?.label}</time> ·
	{#if version.savedByChatId}
		<MessageSlot message={(chat) => m.workflow_saved_by({ chat })}><WorkflowSavingChat id={version.savedByChatId} /></MessageSlot>
	{:else}
		{m.workflow_saved_in_browser()}
	{/if}
</p>
