<script lang="ts">
	import { resolve } from '$app/paths';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	let { prepared }: { prepared: WorkflowPreparedRevision } = $props();
	const chat = $derived(prepared.revision.savedByChatId);
</script>

{#if chat}
	<a class="block break-all underline" href={resolve('/chat/[id]', { id: chat })}>
		{m.workflow_saved_by_chat({ id: chat })}
	</a>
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
