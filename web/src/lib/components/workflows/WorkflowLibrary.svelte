<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import FileCode from '@lucide/svelte/icons/file-code';
	import Copy from '@lucide/svelte/icons/copy';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Search from '@lucide/svelte/icons/search';
	import type { WorkflowRun, WorkflowRunOriginKind } from '$shared/workflow-types';
	import { getAppShell, getNotifications, getScheduledPrompts, getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import { appPath } from '$lib/deployment/paths';
	import { formatScheduledInstant } from '$lib/scheduling/local-schedule';
	import * as m from '$lib/paraglide/messages.js';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import { WorkflowDefinitionBrowser, type WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { WORKFLOW_TEMPLATES, type WorkflowTemplate } from '$lib/workflows/simulation/workflow-templates.js';
	import { workflowRunHref } from '$lib/workflows/runs/workflow-run-link.js';
	import { groupAutomaticWorkflowRuns } from '$lib/workflows/runs/workflow-run-groups.js';
	import { workflowEditorSurface, workflowRunSurface, type PresentationHostId } from '$lib/workspace/surface-types.js';
	import WorkflowDefinitionsDialog from './WorkflowDefinitionsDialog.svelte';
	import WorkflowConfirmDialog from './WorkflowConfirmDialog.svelte';
	import WorkflowPublishedLaunch from './WorkflowPublishedLaunch.svelte';
	import { lazyRenderer } from '$lib/utils/lazy-renderer.js';
	import { runOriginLabel, runStatusLabel, statusTone } from './workflow-labels.js';
	import './workflows.css';

	let { visible, presentation }: { visible: boolean; presentation: Exclude<PresentationHostId, 'dialog'> } = $props();
	const workflows = getWorkflowWorkspace();
	const appShell = getAppShell();
	const schedules = getScheduledPrompts();
	const workspace = getWorkspaceCoordinator();
	const notifications = getNotifications();
	const runOrigins = ['manual', 'schedule', 'pullRequest'] as const satisfies readonly WorkflowRunOriginKind[];
	const catalog = new WorkflowDefinitionBrowser(workflowDefinitionApi);
	let search = $state('');
	let selectedDefinitionId = $state<string | null>(null);
	let launching = $state.raw<WorkflowPreparedRevision | null>(null);
	let configuringPr = $state.raw<WorkflowPreparedRevision | null>(null);
	let configuringSchedule = $state.raw<WorkflowPreparedRevision | null>(null);
	const prTriggerSetup = lazyRenderer(() => import('./WorkflowPullRequestTriggerSetup.svelte'));
	const scheduleSetup = lazyRenderer(() => import('./WorkflowScheduleDialog.svelte'));
	let removingDraft = $state<string | null>(null);
	let draftError = $state<string | null>(null);
	const templates = $derived(WORKFLOW_TEMPLATES.map((template) => ({
		template,
		name: template.id === 'auto-review' ? m.workflow_template_auto_review() : m.workflow_template_release_note(),
	})));
	const searchText = $derived(search.trim().toLocaleLowerCase());
	const shownTemplates = $derived(templates.filter(({ name }) => matches(name, searchText)));
	const shownDrafts = $derived([
		...Object.values(workflows.drafts).map((draft) => ({ id: draft.id, title: draft.displayName, edited: draft.dirty, open: true, canCopy: draft.canCheck })),
		...workflows.storedDrafts.filter((draft) => !workflows.drafts[draft.id]).map((draft) => ({ ...draft, open: false, canCopy: true })),
	].filter((draft) => matches(draft.title || m.workflow_untitled(), searchText)));
	const shownDefinitions = $derived(catalog.definitions.filter((definition) => matches(definition.name, searchText)));
	const shownRuns = $derived(workflows.runList.filter((run) => matches(run.name, searchText)));
	const runGroups = $derived(groupAutomaticWorkflowRuns(shownRuns));
	const schedulesByDefinition = $derived.by(() => {
		const result = new Map<string, { id: string; name?: string; revision: number; next: string | null }[]>();
		for (const schedule of schedules.prompts) {
			if (schedule.target.type !== 'published-workflow') continue;
			const { definitionId, revision, remainingFirings } = schedule.target;
			const current = result.get(definitionId) ?? [];
			current.push({ id: schedule.id, name: schedule.name, revision,
				next: schedule.enabled && remainingFirings > 0 ? schedule.schedule.nextRunAt : null });
			result.set(definitionId, current);
		}
		return result;
	});
	const lastRunByDefinition = $derived.by(() => {
		const result = new Map<string, WorkflowRun>();
		if (workflows.runOrigin || workflows.hasNewerRuns || workflows.runListError) return result;
		for (const run of workflows.runList) {
			const id = run.published?.definitionId;
			if (!id) continue;
			const current = result.get(id);
			if (!current || Date.parse(current.updatedAt) < Date.parse(run.updatedAt)) result.set(id, run);
		}
		return result;
	});
	const windowId = $derived(presentation === 'mobile' ? undefined : presentation);

	onMount(() => () => catalog.dispose());
	$effect(() => {
		if (!visible) {
			selectedDefinitionId = null;
			launching = null;
			configuringPr = null;
			configuringSchedule = null;
			removingDraft = null;
			return;
		}
		if (workflows.ownerReady) {
			untrack(refresh);
			return untrack(() => schedules.watchDetails());
		}
	});
	$effect(() => {
		if (!visible || !workflows.ownerReady) return;
		workflows.refreshStoredDrafts();
	});

	function matches(name: string, query: string): boolean {
		return name.toLocaleLowerCase().includes(query);
	}

	function refresh(): void {
		void catalog.loadDefinitions();
		void workflows.refreshRunList();
		void schedules.refreshInBackground();
	}

	function openDraft(draftId: string): void {
		if (!workflows.openDraft(draftId)) {
			draftError = m.workflow_draft_unavailable();
			return;
		}
		draftError = null;
		void workspace.openWorkflowSurface(workflowEditorSurface(draftId), windowId).catch(reportFailure);
	}

	function duplicateDraft(draftId: string): void {
		const copy = workflows.duplicateDraft(draftId);
		if (copy) openDraft(copy.id);
		else draftError = m.workflow_draft_unavailable();
	}

	async function removeDraft(): Promise<boolean> {
		if (!removingDraft || !workflows.removeClosedDraft(removingDraft)) {
			notifications.error(m.workflow_draft_remove_failed());
			return false;
		}
		draftError = null;
		return true;
	}

	function openRun(runId: string): void {
		workflows.openRun(runId);
		void workspace.openWorkflowSurface(workflowRunSurface(runId), windowId).catch(reportFailure);
	}

	function reportFailure(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	function openTemplate(template: WorkflowTemplate): void {
		if (workflows.ownerReady) openDraft(workflows.createDraft(template).id);
	}

	function openAsDraft(prepared: WorkflowPreparedRevision): void {
		selectedDefinitionId = null;
		openDraft(workflows.createDraftFromDefinition(prepared.revision, prepared.bundle).id);
	}

	function prepareStart(prepared: WorkflowPreparedRevision): void {
		selectedDefinitionId = null;
		launching = prepared;
	}

	function started(run: WorkflowRun): void {
		launching = null;
		void workflows.showLatestRuns();
		openRun(run.runId);
	}

	function viewSchedule(scheduleId?: string): void {
		configuringSchedule = null;
		appShell.openScheduledPrompts(scheduleId);
	}
</script>

{#snippet runRow(run: WorkflowRun)}
	<li><a href={appPath(workflowRunHref(run.runId))} class="library-row" data-workflow-library-run={run.runId}
		onclick={(event) => {
			if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
			event.preventDefault();
			openRun(run.runId);
		}}>
		<span class="min-w-0 break-words">{run.name}</span>
		<span class="flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
			<span>{runOriginLabel(run.origin.kind)}</span>
			{#if run.published}<span>{m.workflow_revision_label({ revision: run.published.revision })}</span>{/if}
			{#if run.isDraftTest}<span>{m.workflow_run_draft_test()}</span>{/if}
			<span class="flex items-center gap-1.5"><span class="workflow-status-shape" data-tone={statusTone(run.status)} aria-hidden="true"></span>{runStatusLabel(run.status)}</span>
		</span>
	</a></li>
{/snippet}

<section class="flex h-full min-w-0 flex-col bg-background" aria-label={m.workflow_sidebar_title()} data-workflow-library>
	<header class="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3">
		<h1 class="text-base font-semibold">{m.workflow_sidebar_title()}</h1>
		<div class="flex min-w-0 items-center gap-2">
			<label class="relative min-w-0">
				<Search class="pointer-events-none absolute start-2 top-2 size-3.5 text-muted-foreground" aria-hidden="true" />
				<input type="search" bind:value={search} aria-label={m.workflow_library_search()} placeholder={m.workflow_library_search()} class="workflow-input w-44 max-w-full ps-7" />
			</label>
			<button type="button" class="workflow-button" title={m.workflow_library_refresh()} aria-label={m.workflow_library_refresh()}
				disabled={!workflows.ownerReady || catalog.loadingDefinitions || workflows.runListLoading} onclick={refresh}>
				<RefreshCw class="size-3.5" aria-hidden="true" />
			</button>
		</div>
	</header>
	<div class="min-h-0 flex-1 overflow-auto px-4 py-3">
		<div class="mx-auto grid max-w-4xl gap-5 pb-5">
			{#if draftError}<p class="text-xs text-destructive" role="alert">{draftError}</p>{/if}
			{#if shownTemplates.length > 0}
				<section aria-label={m.workflow_templates_title()}>
					<h2 class="mb-1 text-xs font-semibold text-muted-foreground">{m.workflow_templates_title()}</h2>
					<ul class="divide-y divide-border border-y border-border">
						{#each shownTemplates as { template, name } (template.id)}
							<li class="flex flex-wrap items-center justify-between gap-2 px-2 py-2 text-sm">
								<span class="flex min-w-0 items-center gap-2 break-words">
									{#if template.id === 'auto-review'}<GitPullRequest class="size-4 shrink-0" aria-hidden="true" />
									{:else}<FileCode class="size-4 shrink-0" aria-hidden="true" />{/if}
									{name}
								</span>
								<button type="button" class="workflow-button" disabled={!workflows.ownerReady}
									aria-label={m.workflow_template_use_named({ name })} data-workflow-template={template.id}
									onclick={() => openTemplate(template)}>{m.workflow_template_use()}</button>
							</li>
						{/each}
					</ul>
				</section>
			{/if}
			{#if shownDrafts.length > 0}
				<section aria-label={m.workflow_library_drafts()}>
					<h2 class="mb-1 text-xs font-semibold text-muted-foreground">{m.workflow_library_drafts()}</h2>
					<ul class="divide-y divide-border border-y border-border">
						{#each shownDrafts as draft (draft.id)}
							<li class="flex items-center gap-1">
								<button type="button" class="library-row min-w-0 flex-1" onclick={() => openDraft(draft.id)} data-workflow-library-draft={draft.id}>
									<span class="min-w-0 break-words">{draft.title || m.workflow_untitled()}</span>
									{#if draft.edited}<span class="text-xs text-muted-foreground">{m.workflow_library_draft_edited()}</span>{/if}
								</button>
								<button type="button" class="workflow-button" disabled={!draft.canCopy} onclick={() => duplicateDraft(draft.id)}
									title={m.workflow_duplicate_draft()} aria-label={m.workflow_duplicate_draft()}><Copy class="size-3.5" aria-hidden="true" /></button>
								{#if !draft.open}
									<button type="button" class="workflow-button" onclick={() => (removingDraft = draft.id)}
										title={m.workflow_remove_draft()} aria-label={m.workflow_remove_draft()}><Trash2 class="size-3.5" aria-hidden="true" /></button>
								{/if}
							</li>
						{/each}
					</ul>
				</section>
			{/if}
			<section aria-label={m.workflow_open()}>
				<h2 class="mb-1 text-xs font-semibold text-muted-foreground">{m.workflow_open()}</h2>
				{#if catalog.error}<p class="text-xs text-destructive" role="alert">{catalog.error}</p>
				{:else if catalog.loadingDefinitions && catalog.definitions.length === 0}<p class="text-xs text-muted-foreground" role="status">{m.workflow_loading()}</p>
				{:else if catalog.definitions.length === 0}<p class="text-xs text-muted-foreground">{m.workflow_open_empty()}</p>
				{:else if shownDefinitions.length === 0}<p class="text-xs text-muted-foreground">{m.workflow_library_no_matches()}</p>{/if}
				<ul class="divide-y divide-border border-y border-border" class:hidden={shownDefinitions.length === 0}>
					{#each shownDefinitions as definition (definition.definitionId)}
						{@const lastRun = lastRunByDefinition.get(definition.definitionId)}
						<li><button type="button" class="library-row" data-workflow-library-definition={definition.definitionId}
							onclick={() => (selectedDefinitionId = definition.definitionId)}>
							<span class="min-w-0 break-words">{definition.name}</span>
							<span class="shrink-0 text-xs text-muted-foreground">{m.workflow_definition_head({ revision: definition.revision })}</span>
						</button>
						{#if lastRun}
							<button type="button" class="library-row ps-4 text-xs text-muted-foreground" onclick={() => openRun(lastRun.runId)}>
								{m.workflow_library_recent_outcome({ status: runStatusLabel(lastRun.status) })}
							</button>
						{/if}
						{#each schedulesByDefinition.get(definition.definitionId) ?? [] as schedule (schedule.id)}
							<button type="button" class="library-row ps-4 text-xs text-muted-foreground" onclick={() => viewSchedule(schedule.id)}>
								<span class="min-w-0 break-words">{schedule.name ?? m.workflow_schedule_target_revision({ revision: schedule.revision })}</span>
								{#if schedule.next}<span>{m.workflow_schedule_next_start({ date: formatScheduledInstant(schedule.next) })}</span>{/if}
							</button>
						{/each}</li>
					{/each}
				</ul>
				{#if catalog.definitionsCursor}
					<button type="button" class="workflow-button mt-2" disabled={catalog.loadingDefinitions}
						onclick={() => void catalog.loadDefinitions(true)}>{m.workflow_load_more()}</button>
				{/if}
			</section>
			<section aria-label={m.workflow_runs_title()}>
				<div class="mb-1 flex flex-wrap items-center justify-between gap-2">
					<h2 class="text-xs font-semibold text-muted-foreground">{m.workflow_runs_title()}</h2>
					<select class="workflow-input" value={workflows.runOrigin ?? ''} aria-label={m.workflow_run_origin_filter()}
						onchange={(event) => void workflows.setRunOrigin(runOrigins.find((origin) => origin === event.currentTarget.value))}
						data-workflow-run-origin-filter>
						<option value="">{m.workflow_run_origin_all()}</option>
						{#each runOrigins as origin (origin)}<option value={origin}>{runOriginLabel(origin)}</option>{/each}
					</select>
				</div>
				{#if workflows.runListError}<p class="text-xs text-destructive" role="alert">{workflows.runListError}</p>
				{:else if workflows.runListLoading && workflows.runList.length === 0}<p class="text-xs text-muted-foreground" role="status">{m.workflow_loading()}</p>
				{:else if workflows.runList.length === 0}<p class="text-xs text-muted-foreground">{m.workflow_runs_page_empty()}</p>
				{:else if shownRuns.length === 0}<p class="text-xs text-muted-foreground">{m.workflow_library_no_matches()}</p>{/if}
				<ul class="divide-y divide-border border-y border-border" class:hidden={shownRuns.length === 0}>
					{#each runGroups.individual as run (run.runId)}
						{@render runRow(run)}
					{/each}
					{#each runGroups.automatic as group (group.definitionId)}
						<li>
							<details data-workflow-automatic-runs={group.definitionId} open={Boolean(workflows.runOrigin && workflows.runOrigin !== 'manual')}>
								<summary class="cursor-pointer break-words px-2 py-2 text-sm focus-visible:ring-2 focus-visible:ring-ring">
									{m.workflow_automatic_run_group({ name: group.name, count: group.runs.length })}
								</summary>
								<ul class="divide-y divide-border border-t border-border ps-3">
									{#each group.runs as run (run.runId)}{@render runRow(run)}{/each}
								</ul>
							</details>
						</li>
					{/each}
				</ul>
				<div class="mt-2 flex flex-wrap gap-2">
					{#if workflows.hasNewerRuns}<button type="button" class="workflow-button" onclick={() => void workflows.showNewerRuns()}>{m.workflow_runs_newer()}</button>{/if}
					{#if workflows.hasOlderRuns}<button type="button" class="workflow-button" onclick={() => void workflows.showOlderRuns()}>{m.workflow_runs_older()}</button>{/if}
				</div>
			</section>
		</div>
	</div>
</section>

{#if visible && selectedDefinitionId}
	<WorkflowDefinitionsDialog initialDefinitionId={selectedDefinitionId} onopendraft={openAsDraft} onstart={prepareStart}
		onconfigurepr={(prepared) => { selectedDefinitionId = null; configuringPr = prepared; }}
		onconfigureschedule={(prepared) => { selectedDefinitionId = null; configuringSchedule = prepared; }}
		onclose={() => (selectedDefinitionId = null)} />
{:else if visible && launching}
	<WorkflowPublishedLaunch prepared={launching} onstarted={started} onclose={() => (launching = null)} />
{:else if visible && configuringPr}
	{#await prTriggerSetup() then Setup}
		<Setup prepared={configuringPr} onstarted={(run) => { configuringPr = null; started(run); }} onclose={() => (configuringPr = null)} />
	{/await}
{:else if visible && configuringSchedule}
	{#await scheduleSetup() then Setup}
		<Setup prepared={configuringSchedule} onclose={() => (configuringSchedule = null)} onviewschedules={viewSchedule} />
	{/await}
{:else if visible && removingDraft}
	<WorkflowConfirmDialog title={m.workflow_close_draft_title()} description={m.workflow_remove_draft_description()}
		confirmLabel={m.workflow_remove_draft()} destructive onconfirm={removeDraft} onclose={() => (removingDraft = null)} />
{/if}

<style>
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
