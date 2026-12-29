<script lang="ts">
	import WorkflowSavingChat from './WorkflowSavingChat.svelte';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import MessageSlot from '$lib/components/shared/MessageSlot.svelte';
	import * as m from '$lib/paraglide/messages.js';

	let { prepared }: { prepared: WorkflowPreparedRevision } = $props();
	const chat = $derived(prepared.revision.savedByChatId);
</script>

{#if chat}
	<p><MessageSlot message={(chat) => m.workflow_saved_by({ chat })}><WorkflowSavingChat id={chat} /></MessageSlot></p>
{/if}
<details>
	<summary class="cursor-pointer font-medium">{m.workflow_source_label()}</summary>
	<div class="max-h-56 overflow-auto">
		{#each Object.entries(prepared.bundle.files) as [file, source] (file)}
			<p class="break-all font-medium">{file}</p>
			<pre class="rounded bg-muted p-2 font-mono text-xs whitespace-pre-wrap wrap-anywhere">{source}</pre>
		{/each}
	</div>
</details>
