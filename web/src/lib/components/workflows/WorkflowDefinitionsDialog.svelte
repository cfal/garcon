<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		getWorkflowBundle,
		getWorkflowDefinition,
		listWorkflowDefinitions,
		validateWorkflow,
	} from '$lib/api/workflows.js';
	import {
		WorkflowDefinitionBrowser,
		type WorkflowDefinitionApi,
		type WorkflowPreparedRevision,
	} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	const defaultApi: WorkflowDefinitionApi = {
		list: (cursor, signal) => listWorkflowDefinitions(cursor, signal),
		detail: (id, cursor, signal) => getWorkflowDefinition(id, cursor, signal),
		bundle: (digest, signal) => getWorkflowBundle(digest, signal),
		validate: (request, signal) => validateWorkflow(request, signal),
	};

	let {
		api = defaultApi,
		onopendraft,
		onstart,
		onclose,
	}: {
		api?: WorkflowDefinitionApi;
		onopendraft: (prepared: WorkflowPreparedRevision) => void;
		onstart: (prepared: WorkflowPreparedRevision) => void;
		onclose: () => void;
	} = $props();
	const browser = new WorkflowDefinitionBrowser(untrack(() => api));
	const prepared = $derived(browser.ready ? browser.prepared : null);
	const blocked = $derived(
		prepared !== null && prepared.diagnostics.some((diagnostic) => diagnostic.severity === 'error'),
	);

	onMount(() => {
		void browser.loadDefinitions();
		return () => browser.dispose();
	});
</script>

<Dialog.Root
	open
	onOpenChange={(value) => {
		if (!value) onclose();
	}}
>
	<Dialog.Content class="max-h-[90vh] overflow-auto sm:max-w-3xl">
		<Dialog.Header>
			<Dialog.Title>{m.workflow_definitions_title()}</Dialog.Title>
			<Dialog.Description>{m.workflow_definitions_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="grid gap-3 text-xs sm:grid-cols-2" data-workflow-definitions>
			<section aria-label={m.workflow_definitions_list()} class="min-h-0">
				<h3 class="mb-1 font-medium">{m.workflow_definitions_list()}</h3>
				{#if browser.definitions.length === 0 && !browser.loadingDefinitions}
					<p class="text-muted-foreground">{m.workflow_open_empty()}</p>
				{/if}
				<ul class="max-h-[45vh] space-y-1 overflow-auto">
					{#each browser.definitions as definition (definition.definitionId)}
						<li>
							<button
								type="button"
								class="flex w-full items-center justify-between gap-2 rounded px-2 py-1.5 text-left hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
								class:bg-accent={browser.selectedDefinitionId === definition.definitionId}
								aria-pressed={browser.selectedDefinitionId === definition.definitionId}
								data-workflow-definition={definition.definitionId}
								onclick={() => void browser.selectDefinition(definition.definitionId)}
							>
								<span class="truncate font-medium">{definition.name}</span>
								<span class="shrink-0 text-muted-foreground"
									>{m.workflow_definition_head({ revision: definition.revision })}</span
								>
							</button>
						</li>
					{/each}
				</ul>
				{#if browser.definitionsCursor}
					<button
						type="button"
						class="workflow-button mt-2"
						disabled={browser.loadingDefinitions}
						onclick={() => void browser.loadDefinitions(true)}>{m.workflow_load_more()}</button
					>
				{/if}
			</section>
			<section aria-label={m.workflow_revisions_title()} class="min-h-0">
				{#if browser.selectedDefinitionId}
					<fieldset class="max-h-[45vh] space-y-1 overflow-auto">
						<legend class="mb-1 font-medium">{m.workflow_revisions_title()}</legend>
						{#each browser.revisions as revision (revision.revision)}
							<label class="flex items-center gap-2 rounded px-2 py-1 hover:bg-accent">
								<input
									type="radio"
									name="workflow-revision"
									value={revision.revision}
									checked={browser.selectedRevision?.revision === revision.revision}
									data-workflow-revision={revision.revision}
									onchange={() => void browser.selectRevision(revision)}
								/>
								<span>{m.workflow_revision_label({ revision: revision.revision })}</span>
								<span class="truncate text-muted-foreground">{revision.name}</span>
							</label>
						{/each}
					</fieldset>
					{#if browser.revisionsCursor}
						<button
							type="button"
							class="workflow-button mt-2"
							disabled={browser.loadingRevisions}
							onclick={() => void browser.loadMoreRevisions()}>{m.workflow_load_more()}</button
						>
					{/if}
				{:else}
					<p class="text-muted-foreground">{m.workflow_definitions_choose()}</p>
				{/if}
			</section>
		</div>
		<p class="text-xs" role="status" data-workflow-revision-status>
			{#if browser.loadingDefinitions || browser.loadingRevisions || browser.preparing}
				{m.workflow_loading()}
			{:else if browser.error}
				<span class="text-destructive">{browser.error}</span>
			{:else if blocked}
				<span class="text-destructive">{m.workflow_revision_invalid()}</span>
			{:else if prepared}
				{m.workflow_revision_ready({ revision: prepared.revision.revision, name: prepared.revision.name })}
			{/if}
		</p>
		<Dialog.Footer>
			<button type="button" class="workflow-button" onclick={onclose}>{m.workflow_cancel()}</button>
			<button
				type="button"
				class="workflow-button"
				disabled={!prepared}
				data-workflow-open-draft
				onclick={() => prepared && onopendraft(prepared)}>{m.workflow_open_as_draft()}</button
			>
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				disabled={!prepared || blocked}
				data-workflow-start-published
				onclick={() => prepared && onstart(prepared)}
			>
				{prepared
					? m.workflow_start_revision({ revision: prepared.revision.revision })
					: m.workflow_start_revision_none()}
			</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
