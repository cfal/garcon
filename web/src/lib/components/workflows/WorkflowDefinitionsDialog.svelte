<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { WorkflowBundle } from '$shared/workflow-types';
	import * as Dialog from '$lib/components/ui/dialog';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import {
		WorkflowDefinitionBrowser,
		loadPinnedWorkflowBundle,
		type WorkflowDefinitionApi,
		type WorkflowPreparedRevision,
	} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowBundleDiff from './WorkflowBundleDiff.svelte';

	let {
		api = workflowDefinitionApi,
		initialDefinitionId,
		onopendraft,
		onstart,
		onconfigurepr,
		onconfigureschedule,
		onclose,
	}: {
		api?: WorkflowDefinitionApi;
		initialDefinitionId?: string;
		onopendraft: (prepared: WorkflowPreparedRevision) => void;
		onstart: (prepared: WorkflowPreparedRevision) => void;
		onconfigurepr?: (prepared: WorkflowPreparedRevision) => void;
		onconfigureschedule?: (prepared: WorkflowPreparedRevision) => void;
		onclose: () => void;
	} = $props();
	const browser = new WorkflowDefinitionBrowser(untrack(() => api));
	const prepared = $derived(browser.ready ? browser.prepared : null);
	const blocked = $derived(
		prepared !== null && prepared.diagnostics.some((diagnostic) => diagnostic.severity === 'error'),
	);
	let compareTo = $state<number | undefined>();
	let comparison = $state.raw<WorkflowBundle | null>(null);
	let compareFailed = $state(false);
	const comparisonRevision = $derived(browser.revisions.find((revision) => revision.revision === compareTo));
	$effect(() => {
		const current = prepared;
		const baseline = comparisonRevision;
		comparison = null;
		compareFailed = false;
		if (!current || !baseline || baseline.revision === current.revision.revision) return;
		const controller = new AbortController();
		void loadPinnedWorkflowBundle(api.bundle, baseline.bundleDigest, controller.signal).then((bundle) => {
			if (!controller.signal.aborted) comparison = bundle;
		}).catch(() => {
			if (!controller.signal.aborted) compareFailed = true;
		});
		return () => controller.abort();
	});

	onMount(() => {
		void browser.loadDefinitions();
		if (initialDefinitionId) void browser.selectDefinition(initialDefinitionId);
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
								onclick={() => {
									compareTo = undefined;
									void browser.selectDefinition(definition.definitionId);
								}}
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
		{#if prepared && browser.revisions.length > 1}
			<label class="flex flex-wrap items-center gap-2 text-xs">
				<span>{m.workflow_compare_revision()}</span>
				<select class="workflow-input text-base" value={compareTo ?? ''} onchange={(event) => {
					compareTo = Number(event.currentTarget.value) || undefined;
				}}>
					<option value="">{m.workflow_compare_revision_none()}</option>
					{#each browser.revisions.filter((revision) => revision.revision !== prepared.revision.revision) as revision (revision.revision)}
						<option value={revision.revision}>{m.workflow_revision_label({ revision: revision.revision })}</option>
					{/each}
				</select>
			</label>
			{#if compareFailed}<p role="alert" class="text-xs text-destructive">{m.workflow_diff_unavailable()}</p>
			{:else if comparison}<WorkflowBundleDiff previous={comparison} current={prepared.bundle} />
			{:else if comparisonRevision && comparisonRevision.revision !== prepared.revision.revision}<p role="status" class="text-xs">{m.workflow_loading()}</p>{/if}
		{/if}
		<Dialog.Footer>
			<button type="button" class="workflow-button" onclick={onclose}>{m.workflow_cancel()}</button>
			<button
				type="button"
				class="workflow-button"
				disabled={!prepared}
				data-workflow-open-draft
				onclick={() => prepared && onopendraft(prepared)}>{m.workflow_open_as_draft()}</button
			>
			{#if onconfigurepr}
				<button type="button" class="workflow-button" disabled={!prepared || blocked}
					data-workflow-configure-pr onclick={() => prepared && onconfigurepr?.(prepared)}>{m.workflow_configure_pr_trigger()}</button>
			{/if}
			{#if onconfigureschedule}
				<button type="button" class="workflow-button" disabled={!prepared?.program || blocked}
					data-workflow-configure-schedule onclick={() => prepared?.program && !blocked && onconfigureschedule?.(prepared)}>{m.workflow_configure_schedule()}</button>
			{/if}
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
