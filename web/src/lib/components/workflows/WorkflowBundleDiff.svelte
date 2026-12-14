<script lang="ts">
	import type { WorkflowBundle } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import { lazyRenderer } from '$lib/utils/lazy-renderer.js';

	let { previous, current }: { previous: WorkflowBundle | null; current: WorkflowBundle } = $props();
	const diffView = lazyRenderer(() => import('./WorkflowSourceDiffView.svelte'));
	let path = $state('');
	const files = $derived([...new Set([...Object.keys(previous?.files ?? {}), ...Object.keys(current.files)])]
		.sort().filter((file) => previous?.files[file] !== current.files[file]));
	const selected = $derived(files.includes(path) ? path : files[0]);
</script>

<section class="min-w-0 space-y-2" aria-label={m.workflow_source_diff()} data-workflow-source-diff>
	{#if previous && previous.entry !== current.entry}<p>{m.workflow_diff_entry({ old: previous.entry, next: current.entry })}</p>{/if}
	{#if previous && previous.semanticsVersion !== current.semanticsVersion}<p>{m.workflow_diff_semantics()}</p>{/if}
	{#if selected}
		<label class="block">
			<span class="text-muted-foreground">{m.workflow_diff_file()}</span>
			<select class="workflow-input mt-1 block w-full" value={selected} onchange={(event) => (path = event.currentTarget.value)}>
				{#each files as file (file)}<option value={file}>{file}</option>{/each}
			</select>
		</label>
		{#await diffView() then WorkflowSourceDiffView}
			<WorkflowSourceDiffView previous={previous?.files[selected] ?? ''} current={current.files[selected] ?? ''} />
		{:catch}
			<p role="alert">{m.workflow_diff_unavailable()}</p>
		{/await}
	{:else}
		<p class="text-muted-foreground">{m.workflow_diff_no_source_changes()}</p>
	{/if}
</section>
