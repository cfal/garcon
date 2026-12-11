<script lang="ts">
	import { onMount } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowDefinition } from '$shared/workflow-types';
	import { getWorkflowBundle, listWorkflowDefinitions } from '$lib/api/workflows.js';
	import { isAbortError } from '$lib/utils/is-abort-error.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		onopen,
		onclose,
	}: {
		onopen: (definition: WorkflowDefinition, bundle: { entry: string; files: Record<string, string> }) => void;
		onclose: () => void;
	} = $props();
	let definitions = $state.raw<readonly WorkflowDefinition[]>([]);
	let cursor = $state<string | null>(null);
	let loading = $state(false);
	let opening = $state<string | null>(null);
	let error = $state<string | null>(null);
	const controller = new AbortController();

	async function load(next?: string): Promise<void> {
		loading = true;
		error = null;
		try {
			const page = await listWorkflowDefinitions(next, controller.signal);
			definitions = next ? [...definitions, ...page.definitions] : page.definitions;
			cursor = page.nextCursor ?? null;
		} catch (failure) {
			if (!isAbortError(failure)) error = failure instanceof Error ? failure.message : String(failure);
		} finally {
			loading = false;
		}
	}

	async function open(definition: WorkflowDefinition): Promise<void> {
		if (opening) return;
		opening = definition.definitionId;
		error = null;
		try {
			const response = await getWorkflowBundle(definition.bundleDigest, controller.signal);
			onopen(definition, response.bundle);
		} catch (failure) {
			if (!isAbortError(failure)) error = failure instanceof Error ? failure.message : String(failure);
		} finally {
			opening = null;
		}
	}

	onMount(() => {
		void load();
		return () => controller.abort();
	});
</script>

<Dialog.Root
	open
	onOpenChange={(value) => {
		if (!value) onclose();
	}}
>
	<Dialog.Content class="sm:max-w-lg">
		<Dialog.Header>
			<Dialog.Title>{m.workflow_open_title()}</Dialog.Title>
			<Dialog.Description>{m.workflow_open_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="max-h-[50vh] overflow-auto text-xs">
			{#if definitions.length === 0 && !loading && !error}
				<p class="text-muted-foreground">{m.workflow_open_empty()}</p>
			{/if}
			<ul class="space-y-1">
				{#each definitions as definition (definition.definitionId)}
					<li>
						<button
							type="button"
							class="flex w-full items-center justify-between gap-2 rounded px-2 py-1.5 text-left hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
							disabled={opening !== null}
							onclick={() => void open(definition)}
						>
							<span class="truncate font-medium">{definition.name}</span>
							<span class="shrink-0 text-muted-foreground"
								>{m.workflow_revision_label({ revision: definition.revision })}</span
							>
						</button>
					</li>
				{/each}
			</ul>
			{#if cursor}
				<button type="button" class="workflow-button mt-2" disabled={loading} onclick={() => void load(cursor ?? undefined)}
					>{m.workflow_load_more()}</button
				>
			{/if}
			{#if loading}<p class="mt-2 text-muted-foreground" role="status">{m.workflow_loading()}</p>{/if}
			{#if error}<p class="mt-2 text-destructive" role="alert">{error}</p>{/if}
		</div>
	</Dialog.Content>
</Dialog.Root>
