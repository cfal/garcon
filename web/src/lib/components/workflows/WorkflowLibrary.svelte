<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import WorkflowRunDefaults from './WorkflowRunDefaults.svelte';
	import Sliders from '@lucide/svelte/icons/sliders-horizontal';
	import WorkflowSaveDialog from './WorkflowSaveDialog.svelte';
	import {
		DropdownMenu,
		DropdownMenuTrigger,
		DropdownMenuContent,
		DropdownMenuItem,
	} from '$lib/components/ui/dropdown-menu';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import FileUp from '@lucide/svelte/icons/file-up';
	import Plus from '@lucide/svelte/icons/plus';
	import Copy from '@lucide/svelte/icons/copy';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Clock from '@lucide/svelte/icons/clock';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Play from '@lucide/svelte/icons/play';
	import Search from '@lucide/svelte/icons/search';
	import {
		getAppShell,
		getNotifications,
		getScheduledPrompts,
		getWorkflowWorkspace,
		getWorkspaceCoordinator,
		getWorkspaceContext,
	} from '$lib/context';

	import { formatScheduledInstant } from '$lib/scheduling/local-schedule';
	import * as m from '$lib/paraglide/messages.js';
	import type { PresentationHostId } from '$lib/workspace/surface-types.js';
	import { WorkflowLibraryState } from './workflow-library-state.svelte.js';
	import WorkflowConfirmDialog from './WorkflowConfirmDialog.svelte';
	import WorkflowDefinitionDetails from './WorkflowDefinitionDetails.svelte';

	import WorkflowSavedLaunch from './WorkflowSavedLaunch.svelte';
	import WorkflowScheduleReview from './WorkflowScheduleReview.svelte';

	import './workflows.css';

	let {
		visible,
		presentation,
		onviewruns,
	}: {
		visible: boolean;
		onviewruns: (id: string) => void;
		presentation: Exclude<PresentationHostId, 'dialog'>;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspaceContext = getWorkspaceContext();
	let importInput = $state<HTMLInputElement | null>(null);

	const library = untrack(() => new WorkflowLibraryState({
		get visible() { return visible; },
		get presentation() { return presentation; },
		workflows,
		appShell: getAppShell(),
		schedules: getScheduledPrompts(),
		workspace: getWorkspaceCoordinator(),
		notifications: getNotifications(),
	}));
	library.watch();
	onDestroy(() => library.dispose());

	function chooseImport(): void {
		if (library.canImport) importInput?.click();
	}

	function importFile(input: HTMLInputElement): void {
		const file = input.files?.[0];
		input.value = '';
		if (file) void library.importSource(file);
	}
</script>

<section
	class="flex h-full min-w-0 flex-col bg-background"
	aria-label={m.workflow_sidebar_title()}
	data-workflow-library
>
	<header class="shrink-0 border-b border-border px-4 py-3">
		<div class="library-toolbar mx-auto max-w-4xl">
			<div class="library-search">
				<label class="relative min-w-0 flex-1">
					<Search
						class="pointer-events-none absolute start-2 top-1/2 size-3.5 -translate-y-1/2 text-muted-foreground"
						aria-hidden="true"
					/>
					<input
						type="search"
						bind:value={library.search}
						aria-label={m.workflow_library_search()}
						placeholder={m.workflow_library_search()}
						class="workflow-input w-full"
					/>
				</label>
				<button
					type="button"
					class="workflow-button"
					title={m.workflow_library_refresh()}
					aria-label={m.workflow_library_refresh()}
					disabled={!library.canInteract || library.catalog.loadingDefinitions}
					onclick={() => library.refresh()}
					data-workflow-library-refresh
				>
					<RefreshCw class="size-3.5" aria-hidden="true" />
				</button>
			</div>
			<button
				type="button"
				class="workflow-button"
				title={m.workflow_import()}
				disabled={!library.canInteract}
				onclick={chooseImport}
				data-workflow-import
			>
				<FileUp class="size-3.5" aria-hidden="true" />{m.workflow_library_action_import()}
			</button>
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				title={m.workflow_new()}
				disabled={!library.canInteract}
				onclick={() => library.newWorkflow()}
				data-workflow-new
			>
				<Plus class="size-3.5" aria-hidden="true" />{m.workflow_library_action_new()}
			</button>

			<input
				bind:this={importInput}
				type="file"
				accept=".json,application/json"
				class="hidden"
				tabindex="-1"
				aria-hidden="true"
				onchange={(event) => importFile(event.currentTarget)}
				data-workflow-import-input
			/>
		</div>
	</header>
	<div class="min-h-0 flex-1 overflow-auto px-4 py-3">
		<div class="mx-auto grid max-w-4xl gap-5 pb-5">
			{#if library.draftError}<p class="text-xs text-destructive" role="alert">{library.draftError}</p>{/if}

			{#if library.shownDrafts.length > 0}
				<section aria-label={m.workflow_library_drafts()}>
					<h2 class="mb-1 text-xs font-semibold text-muted-foreground">
						{m.workflow_library_drafts()}
					</h2>
					<ul class="divide-y divide-border border-y border-border">
						{#each library.shownDrafts as draft (draft.id)}
							<li class="flex items-center gap-1">
								<button
									type="button"
									class="library-row min-w-0 flex-1"
									disabled={!library.canInteract}
									onclick={() => library.openDraft(draft.id)}
									data-workflow-library-draft={draft.id}
								>
									<span class="min-w-0 break-words">{draft.title || m.workflow_untitled()}</span>
									{#if draft.edited}<span class="text-xs text-muted-foreground"
											>{m.workflow_library_draft_edited()}</span
										>{/if}
								</button>
								<button
									type="button"
									class="workflow-button"
									disabled={!library.canInteract || !draft.canCopy}
									onclick={() => library.duplicateDraft(draft.id)}
									title={m.workflow_duplicate_draft()}
									aria-label={m.workflow_duplicate_draft()}
									><Copy class="size-3.5" aria-hidden="true" /></button
								>
								{#if !draft.open}
									<button
										type="button"
										class="workflow-button"
										disabled={!library.canInteract}
										onclick={() => library.requestRemoval(draft.id)}
										title={m.workflow_remove_draft()}
										aria-label={m.workflow_remove_draft()}
										><Trash2 class="size-3.5" aria-hidden="true" /></button
									>
								{/if}
							</li>
						{/each}
					</ul>
				</section>
			{/if}
			<section aria-label={m.workflow_library_action_saved_workflows()}>
				<h2 class="mb-1 text-xs font-semibold text-muted-foreground">
					{m.workflow_library_action_saved_workflows()}
				</h2>
				{#if !workflows.ownerReady}
					<p class="text-xs text-muted-foreground" role="status">{m.workflow_loading()}</p>
				{:else if library.catalog.loadingDefinitions && library.catalog.definitions.length === 0}
					<p class="text-xs text-muted-foreground" role="status">{m.workflow_loading()}</p>
				{:else if library.catalog.definitions.length === 0}
					{#if library.catalog.error}
						<div class="flex flex-wrap items-center gap-2 text-xs">
							<p class="text-destructive" role="alert">{library.catalog.error}</p>
							<button
								type="button"
								class="workflow-button"
								disabled={library.catalog.loadingDefinitions}
								onclick={() => library.retryCatalog()}>{m.workflow_retry()}</button
							>
						</div>
					{:else}<p class="text-xs text-muted-foreground">
							{m.workflow_library_action_saved_empty()}
						</p>{/if}
				{:else}
					{#if library.catalog.error}
						<div class="mb-2 flex flex-wrap items-center gap-2 text-xs">
							<p class="text-destructive" role="alert">{library.catalog.error}</p>
							<button
								type="button"
								class="workflow-button"
								disabled={library.catalog.loadingDefinitions}
								onclick={() => library.retryCatalog()}>{m.workflow_retry()}</button
							>
						</div>
					{/if}
					{#if library.shownDefinitions.length === 0}<p class="text-xs text-muted-foreground">
							{m.workflow_library_no_matches()}
						</p>{/if}
					<ul
						class="divide-y divide-border border-y border-border"
						class:hidden={library.shownDefinitions.length === 0}
					>
						{#each library.shownDefinitions as definition (definition.definitionId)}
							<li>
								<div class="saved-workflow">
									<button
										type="button"
										class="saved-name text-start text-sm font-semibold hover:underline"
										disabled={!library.canInteract}
										onclick={() => library.quickAction(definition, 'edit')}>{definition.name}</button
									>

									<button
										type="button"
										class="saved-history text-xs text-muted-foreground hover:underline"
										data-workflow-library-definition={definition.definitionId}
										disabled={!library.canInteract}
										onclick={() => library.openDefinition(definition.definitionId)}
										>{m.workflow_launch_revision({ revision: definition.revision })} · {m.workflow_detail_history()}</button
									>
									<button
										type="button"
										class="saved-runs text-xs text-primary hover:underline"
										disabled={!library.canInteract}
										onclick={() => onviewruns(definition.definitionId)}
										><Clock
											class="size-3.5"
											aria-hidden="true"
										/>{m.workflow_library_view_runs()}</button
									>
									<div class="saved-actions">
										<button
											type="button"
											class="workflow-button"
											disabled={!library.canInteract}
											onclick={() => library.quickAction(definition, 'edit')}
											><Pencil
												class="size-3.5"
												aria-hidden="true"
											/>{m.workflow_library_edit()}</button
										>
										<button
											type="button"
											class="workflow-button workflow-button-primary"
											disabled={!library.canInteract}
											onclick={() => library.quickAction(definition, 'run')}
											><Play
												class="size-3.5"
												aria-hidden="true"
											/>{m.workflow_editor_action_run()}</button
										>
										<DropdownMenu>
											<DropdownMenuTrigger
												class="workflow-button"
												disabled={!library.canInteract}
												aria-label={m.workflow_library_more({ name: definition.name })}
												><Ellipsis class="size-4" /></DropdownMenuTrigger
											>
											<DropdownMenuContent align="end">
												<DropdownMenuItem onSelect={() => void library.quickAction(definition, 'duplicate')}
													><Copy class="size-4" />{m.workflow_library_duplicate()}</DropdownMenuItem
												>
												<DropdownMenuItem onSelect={() => void library.quickAction(definition, 'defaults')}
													><Sliders class="size-4" />{m.workflow_run_defaults()}</DropdownMenuItem
												>
												<DropdownMenuItem
													class="text-destructive"
													onSelect={() => library.requestDelete(definition)}
													><Trash2 class="size-4" />{m.workflow_library_delete()}</DropdownMenuItem
												>
											</DropdownMenuContent>
										</DropdownMenu>
									</div>
								</div>
								{#each library.schedulesByDefinition.get(definition.definitionId) ?? [] as schedule (schedule.id)}
									<div
										class="flex flex-wrap items-center gap-1 ps-4"
										data-workflow-library-schedule={schedule.id}
									>
										<button
											type="button"
											class="library-row min-w-0 flex-1 text-xs text-muted-foreground"
											disabled={!library.canInteract}
											onclick={() => library.viewSchedule(schedule.id)}
										>
											<span class="min-w-0 break-words"
												>{schedule.name ?? m.workflow_library_action_schedule_unnamed()}</span
											>
											{#if schedule.next}<span
													>{m.workflow_schedule_next_start({
														date: formatScheduledInstant(schedule.next),
													})}</span
												>{/if}
										</button>
										{#if library.canInteract}
											<WorkflowScheduleReview
												scheduleId={schedule.id}
												onviewschedules={(id) => library.viewSchedule(id)}
											/>
										{/if}
									</div>
								{/each}
							</li>
						{/each}
					</ul>
					{#if library.catalog.definitionsCursor}
						<button
							type="button"
							class="workflow-button mt-2"
							disabled={!library.canInteract || library.catalog.loadingDefinitions}
							onclick={() => library.loadMoreCatalog()}>{m.workflow_load_more()}</button
						>
					{/if}
				{/if}
			</section>
		</div>
	</div>
</section>

{#if visible && workflows.ownerReady && !library.preparing && library.catalog.selectedDefinitionId}
	<WorkflowDefinitionDetails
		browser={library.catalog}
		onopendraft={(prepared, copy) => library.openAsDraft(prepared, copy)}
		onstart={(prepared, earlier) => library.prepareStart(prepared, earlier)}
		onrestore={(prepared, latest) => library.restoreDefinition(prepared, latest)}
		onclose={() => library.closeDetails()}
	/>
{:else if visible && library.launching}
	{@const pendingLaunch = library.launching}
	<WorkflowSavedLaunch
		prepared={pendingLaunch.prepared}
		earlier={pendingLaunch.earlier}
		onstarted={(run) => library.started(run, pendingLaunch)}
		onclose={() => library.closeLaunch(pendingLaunch)}
	/>
{:else if visible && library.saving}
	{@const pending = library.saving}
	<WorkflowSaveDialog
		session={pending.session}
		action={pending.action}
		onsaved={() => {}}
		onclose={() => library.closeSave()}
	>
		{#snippet defaultsEditor()}
			{#if pending.action === 'defaults'}
				<WorkflowRunDefaults
					program={pending.program ?? undefined}
					defaults={pending.session.runDefaults}
					onchange={(value) => pending.session.setRunDefaults(value)}
					executorId={workspaceContext.current?.executorId ?? 'local'}
				/>
				<p class="text-muted-foreground">{m.workflow_defaults_help()}</p>
			{/if}
		{/snippet}
	</WorkflowSaveDialog>
{:else if visible && library.deleting}
	<WorkflowConfirmDialog
		title={m.workflow_library_delete()}
		description={m.workflow_library_delete_scope({ name: library.deleting.name })}
		confirmLabel={m.workflow_library_delete()}
		destructive
		onconfirm={() => library.deleteDefinition()}
		onclose={() => library.cancelDelete()}
	/>
{:else if visible && library.removingDraft}
	<WorkflowConfirmDialog
		title={m.workflow_close_draft_title()}
		description={m.workflow_library_action_remove_draft_description()}
		confirmLabel={m.workflow_remove_draft()}
		destructive
		onconfirm={() => library.removeDraft()}
		onclose={() => library.cancelRemoveDraft()}
	/>
{/if}

<style>
	.library-toolbar,
	.saved-workflow {
		display: grid;
		align-items: center;
		gap: 0.5rem;
	}
	.library-toolbar {
		grid-template-columns: minmax(0, 16rem) auto auto;
		justify-content: start;
	}
	.library-search,
	.saved-actions {
		display: flex;
		align-items: center;
		gap: 0.5rem;
	}
	.library-search input.workflow-input {
		padding-inline-start: 1.875rem;
	}
	.library-toolbar :global(.workflow-button),
	.library-search input,
	.saved-actions :global(.workflow-button) {
		min-height: 2rem;
		justify-content: center;
	}
	.saved-workflow {
		grid-template-areas: 'name name actions' 'history runs actions';
		grid-template-columns: auto 1fr auto;
		justify-items: start;
		padding-block: 1rem;
		column-gap: 0.875rem;
	}
	.saved-name {
		grid-area: name;
		max-width: 100%;
		overflow-wrap: anywhere;
	}
	.saved-history {
		grid-area: history;
		white-space: nowrap;
	}
	.saved-runs {
		grid-area: runs;
		display: inline-flex;
		align-items: center;
		gap: 0.375rem;
		white-space: nowrap;
	}
	.saved-actions {
		grid-area: actions;
	}
	@media (max-width: 36rem) {
		.library-toolbar {
			grid-template-columns: repeat(2, minmax(0, 1fr));
		}
		.library-search {
			grid-column: 1 / -1;
		}
		.library-toolbar :global(.workflow-button),
		.library-search input,
		.saved-actions :global(.workflow-button) {
			min-height: 2.25rem;
		}
		.saved-workflow {
			grid-template-areas: 'name name' 'history history' 'runs actions';
			grid-template-columns: minmax(0, 1fr) auto;
			gap: 0.375rem;
		}
		.saved-actions {
			gap: 0.375rem;
		}
		.saved-history,
		.saved-runs {
			min-height: 1.5rem;
		}
		.saved-actions :global(.workflow-button) {
			padding-inline: 0.5rem;
		}
	}

	.library-row {
		display: flex;
		width: 100%;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.25rem 0.75rem;
		padding: 0.5rem;
		text-align: start;
		font-size: 0.875rem;
	}
	.library-row:hover {
		background: hsl(var(--accent));
	}
	.library-row:focus-visible {
		outline: 2px solid hsl(var(--ring));
		outline-offset: -2px;
	}
</style>
