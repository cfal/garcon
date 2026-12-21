<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import FileCode from '@lucide/svelte/icons/file-code';
	import FileUp from '@lucide/svelte/icons/file-up';
	import Plus from '@lucide/svelte/icons/plus';
	import Copy from '@lucide/svelte/icons/copy';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Search from '@lucide/svelte/icons/search';
	import {
		WORKFLOW_MAX_BUNDLE_BYTES,
		WORKFLOW_MAX_BUNDLE_FILES,
		type WorkflowDefinition,
		type WorkflowRun,
		type WorkflowRunOriginKind,
	} from '$shared/workflow-types';
	import {
		getAppShell,
		getNotifications,
		getScheduledPrompts,
		getWorkflowWorkspace,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import { appPath } from '$lib/deployment/paths';
	import { formatScheduledInstant } from '$lib/scheduling/local-schedule';
	import * as m from '$lib/paraglide/messages.js';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import {
		WorkflowDefinitionBrowser,
		type WorkflowPreparedRevision,
	} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import {
		WORKFLOW_SOURCE_FILE_MAX_BYTES,
		parseWorkflowSourceFile,
		type WorkflowSourceFileProblem,
	} from '$lib/workflows/source/workflow-source-file.js';
	import {
		WORKFLOW_TEMPLATES,
		type WorkflowTemplate,
	} from '$lib/workflows/simulation/workflow-templates.js';
	import { workflowRunHref } from '$lib/workflows/runs/workflow-run-link.js';
	import { groupAutomaticWorkflowRuns } from '$lib/workflows/runs/workflow-run-groups.js';
	import {
		workflowEditorSurface,
		workflowRunSurface,
		type PresentationHostId,
	} from '$lib/workspace/surface-types.js';
	import WorkflowConfirmDialog from './WorkflowConfirmDialog.svelte';
	import WorkflowDefinitionDetails from './WorkflowDefinitionDetails.svelte';
	import WorkflowFromFilesDialog from './WorkflowFromFilesDialog.svelte';
	import WorkflowSavedLaunch from './WorkflowSavedLaunch.svelte';
	import WorkflowScheduleReview from './WorkflowScheduleReview.svelte';
	import { lazyRenderer } from '$lib/utils/lazy-renderer.js';
	import { runOriginLabel, runStatusLabel, statusTone } from './workflow-labels.js';
	import './workflows.css';

	let {
		visible,
		presentation,
	}: { visible: boolean; presentation: Exclude<PresentationHostId, 'dialog'> } = $props();
	const workflows = getWorkflowWorkspace();
	const appShell = getAppShell();
	const schedules = getScheduledPrompts();
	const workspace = getWorkspaceCoordinator();
	const notifications = getNotifications();
	const runOrigins = [
		'manual',
		'schedule',
		'pullRequest',
	] as const satisfies readonly WorkflowRunOriginKind[];
	interface DialogAttempt {
		readonly prepared: WorkflowPreparedRevision;
		readonly earlier: boolean;
		readonly epoch: number;
		readonly windowId: string | undefined;
		readonly generation: number;
	}
	let search = $state('');
	let launching = $state.raw<DialogAttempt | null>(null);
	let configuringPr = $state.raw<DialogAttempt | null>(null);
	let configuringSchedule = $state.raw<{
		prepared: WorkflowPreparedRevision;
		epoch: number;
	} | null>(null);
	let fromFiles = $state.raw<{ epoch: number } | null>(null);
	let removingDraft = $state.raw<{ id: string; epoch: number } | null>(null);
	let draftError = $state<string | null>(null);
	let importInput = $state<HTMLInputElement | null>(null);
	let catalog = $state.raw(createCatalog());
	let catalogOwnerEpoch = untrack(() => workflows.ownerEpoch);
	let lastSaveEpoch = untrack(() => workflows.saveEpoch);
	let selectedEpoch: number | null = null;
	let disposed = false;
	let transientGeneration = 0;
	const prTriggerSetup = lazyRenderer(() => import('./WorkflowPullRequestTriggerSetup.svelte'));
	const scheduleSetup = lazyRenderer(() => import('./WorkflowScheduleDialog.svelte'));
	const templates = $derived(
		WORKFLOW_TEMPLATES.map((template) => ({
			template,
			name:
				template.id === 'auto-review'
					? m.workflow_template_auto_review()
					: m.workflow_template_release_note(),
		})),
	);
	const searchText = $derived(search.trim().toLocaleLowerCase());
	const shownTemplates = $derived(templates.filter(({ name }) => matches(name, searchText)));
	const shownDrafts = $derived(
		[
			...Object.values(workflows.drafts).map((draft) => ({
				id: draft.id,
				title: draft.displayName,
				edited: draft.dirty,
				open: true,
				canCopy: draft.canCheck,
			})),
			...workflows.storedDrafts
				.filter((draft) => !workflows.drafts[draft.id])
				.map((draft) => ({ ...draft, open: false, canCopy: true })),
		].filter((draft) => matches(draft.title || m.workflow_untitled(), searchText)),
	);
	const shownDefinitions = $derived(
		catalog.definitions.filter((definition) => matches(definition.name, searchText)),
	);
	const shownRuns = $derived(workflows.runList.filter((run) => matches(run.name, searchText)));
	const runGroups = $derived(groupAutomaticWorkflowRuns(shownRuns));
	const schedulesByDefinition = $derived.by(() => {
		const result = new Map<string, { id: string; name?: string; next: string | null }[]>();
		for (const schedule of schedules.prompts) {
			if (schedule.target.type !== 'published-workflow') continue;
			const { definitionId, remainingFirings } = schedule.target;
			const current = result.get(definitionId) ?? [];
			current.push({
				id: schedule.id,
				name: schedule.name,
				next: schedule.enabled && remainingFirings > 0 ? schedule.schedule.nextRunAt : null,
			});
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
			if (!current || Date.parse(current.updatedAt) < Date.parse(run.updatedAt))
				result.set(id, run);
		}
		return result;
	});
	const windowId = $derived(presentation === 'mobile' ? undefined : presentation);
	const canInteract = $derived(visible && workflows.ownerReady);

	onMount(() => () => {
		disposed = true;
		catalog.dispose();
	});

	$effect(() => {
		if (!visible || !workflows.ownerReady) return;
		workflows.setLibraryVisible(true);
		return () => {
			workflows.setLibraryVisible(false);
		};
	});

	$effect(() => {
		const epoch = workflows.ownerEpoch;
		const ready = workflows.ownerReady;
		if (epoch !== catalogOwnerEpoch) {
			catalogOwnerEpoch = epoch;
			untrack(clearTransient);
			untrack(replaceCatalog);
		}
		if (!visible || !ready) {
			untrack(clearTransient);
			return;
		}
		untrack(refresh);
		return untrack(() => schedules.watchDetails());
	});

	$effect(() => {
		const saveEpoch = workflows.saveEpoch;
		if (saveEpoch === lastSaveEpoch) return;
		lastSaveEpoch = saveEpoch;
		if (!visible || !workflows.ownerReady) return;
		untrack(() => void refreshCatalog());
	});

	$effect(() => {
		if (!visible || !workflows.ownerReady) return;
		workflows.ownerEpoch;
		workflows.refreshStoredDrafts();
	});

	function createCatalog(): WorkflowDefinitionBrowser {
		return new WorkflowDefinitionBrowser(workflowDefinitionApi);
	}

	function replaceCatalog(): void {
		const previous = catalog;
		catalog = createCatalog();
		previous.dispose();
	}

	function clearTransient(): void {
		transientGeneration += 1;
		catalog.clearSelection();
		selectedEpoch = null;
		launching = null;
		configuringPr = null;
		configuringSchedule = null;
		fromFiles = null;
		removingDraft = null;
		draftError = null;
	}

	function actionEpoch(): number | null {
		return !disposed && visible && workflows.ownerReady ? workflows.ownerEpoch : null;
	}

	function isCurrent(epoch: number): boolean {
		return !disposed && visible && workflows.ownerReady && workflows.ownerEpoch === epoch;
	}

	function refresh(): void {
		if (!visible || !workflows.ownerReady || disposed) return;
		workflows.invalidateDefinitionCatalog();
		void workflows.refreshRunList();
		void schedules.refreshInBackground();
	}

	async function refreshCatalog(): Promise<void> {
		const epoch = workflows.ownerEpoch;
		const activeCatalog = catalog;
		const selectedId = activeCatalog.selectedDefinitionId;
		const prime = workflows.saveHeads.captureCatalogPrime();
		const fresh = await activeCatalog.loadDefinitions();
		if (
			!isCurrent(epoch) ||
			activeCatalog !== catalog ||
			activeCatalog.error ||
			activeCatalog.loadingDefinitions
		)
			return;
		prime(fresh);
		if (selectedId && activeCatalog.selectedDefinitionId === selectedId) {
			void activeCatalog.refreshHead();
		}
	}

	async function loadCatalogPage(more: boolean): Promise<void> {
		const epoch = actionEpoch();
		if (epoch === null) return;
		const activeCatalog = catalog;
		const prime = workflows.saveHeads.captureCatalogPrime();
		const fresh = await activeCatalog.loadDefinitions(more);
		if (
			!isCurrent(epoch) ||
			activeCatalog !== catalog ||
			activeCatalog.error ||
			activeCatalog.loadingDefinitions
		)
			return;
		prime(fresh);
	}

	function retryCatalog(): void {
		void loadCatalogPage(false);
	}

	function loadMoreCatalog(): void {
		void loadCatalogPage(true);
	}

	function matches(name: string, query: string): boolean {
		return name.toLocaleLowerCase().includes(query);
	}

	function reportFailure(error: unknown, epoch: number): void {
		if (!isCurrent(epoch)) return;
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	function openEditor(draftId: string, epoch: number): void {
		if (!isCurrent(epoch)) return;
		void workspace
			.openWorkflowSurface(workflowEditorSurface(draftId), windowId)
			.catch((error) => reportFailure(error, epoch));
	}

	function openDraft(draftId: string, epoch: number): void {
		if (!isCurrent(epoch)) return;
		if (!workflows.openDraft(draftId)) {
			draftError = m.workflow_draft_unavailable();
			return;
		}
		draftError = null;
		openEditor(draftId, epoch);
	}

	function newWorkflow(): void {
		const epoch = actionEpoch();
		if (epoch === null) return;
		const session = workflows.createDraft();
		openEditor(session.id, epoch);
	}

	function openTemplate(template: WorkflowTemplate): void {
		const epoch = actionEpoch();
		if (epoch === null) return;
		const session = workflows.createDraft(template);
		openEditor(session.id, epoch);
	}

	function duplicateDraft(draftId: string): void {
		const epoch = actionEpoch();
		if (epoch === null) return;
		const copy = workflows.duplicateDraft(draftId);
		if (copy) openDraft(copy.id, epoch);
		else draftError = m.workflow_draft_unavailable();
	}

	async function removeDraft(): Promise<boolean> {
		const pending = removingDraft;
		if (!pending || !isCurrent(pending.epoch)) return false;
		if (!workflows.removeClosedDraft(pending.id)) {
			notifications.error(m.workflow_draft_remove_failed());
			return false;
		}
		draftError = null;
		return true;
	}

	function openRun(runId: string, epoch: number): void {
		if (!isCurrent(epoch)) return;
		workflows.openRun(runId);
		void workspace
			.openWorkflowSurface(workflowRunSurface(runId), windowId)
			.catch((error) => reportFailure(error, epoch));
	}

	function openRunFromClick(runId: string): void {
		const epoch = actionEpoch();
		if (epoch !== null) openRun(runId, epoch);
	}

	function openDefinition(definitionId: string): void {
		const epoch = actionEpoch();
		if (epoch === null) return;
		selectedEpoch = epoch;
		draftError = null;
		void catalog.selectDefinition(definitionId);
	}

	function closeDetails(): void {
		catalog.clearSelection();
		selectedEpoch = null;
	}

	function openAsDraft(prepared: WorkflowPreparedRevision, asCopy: boolean): void {
		const epoch = selectedEpoch;
		if (epoch === null || !isCurrent(epoch)) return;
		closeDetails();
		const session = workflows.createDraftFromDefinition(prepared.revision, prepared.bundle, asCopy);
		openEditor(session.id, epoch);
	}

	function restoreDefinition(prepared: WorkflowPreparedRevision, latest: WorkflowDefinition): void {
		const epoch = selectedEpoch;
		if (epoch === null || !isCurrent(epoch)) return;
		closeDetails();
		const session = workflows.createRestoreDraft(latest, prepared.bundle);
		openEditor(session.id, epoch);
	}

	function prepareStart(prepared: WorkflowPreparedRevision, earlier: boolean): void {
		const epoch = selectedEpoch;
		if (epoch === null || !isCurrent(epoch)) return;
		closeDetails();
		launching = { prepared, earlier, epoch, windowId, generation: transientGeneration };
	}

	function configurePr(prepared: WorkflowPreparedRevision, earlier: boolean): void {
		const epoch = selectedEpoch;
		if (epoch === null || !isCurrent(epoch)) return;
		closeDetails();
		configuringPr = { prepared, earlier, epoch, windowId, generation: transientGeneration };
	}

	function configureSchedule(prepared: WorkflowPreparedRevision): void {
		const epoch = selectedEpoch;
		if (epoch === null || !isCurrent(epoch)) return;
		closeDetails();
		configuringSchedule = { prepared, epoch };
	}

	function attemptCurrent(attempt: DialogAttempt): boolean {
		return (
			isCurrent(attempt.epoch) &&
			transientGeneration === attempt.generation &&
			windowId === attempt.windowId
		);
	}

	function noNewerStartDialog(): boolean {
		return launching === null && configuringPr === null;
	}

	async function finishStart(run: WorkflowRun, attempt: DialogAttempt): Promise<void> {
		if (!attemptCurrent(attempt) || !noNewerStartDialog()) return;
		await workflows.showLatestRuns();
		if (!attemptCurrent(attempt) || !noNewerStartDialog()) return;
		openRun(run.runId, attempt.epoch);
	}

	function started(run: WorkflowRun, attempt: DialogAttempt): void {
		if (launching !== attempt) return;
		launching = null;
		void finishStart(run, attempt);
	}

	function startedFromPr(run: WorkflowRun, attempt: DialogAttempt): void {
		if (configuringPr !== attempt) return;
		configuringPr = null;
		void finishStart(run, attempt);
	}

	function closeLaunch(attempt: DialogAttempt): void {
		if (launching === attempt) launching = null;
	}

	function closePr(attempt: DialogAttempt): void {
		if (configuringPr === attempt) configuringPr = null;
	}

	function viewSchedule(scheduleId?: string): void {
		if (actionEpoch() === null) return;
		appShell.openScheduledPrompts(scheduleId);
	}

	function viewScheduleFromDialog(scheduleId?: string): void {
		const pending = configuringSchedule;
		configuringSchedule = null;
		if (!pending || !isCurrent(pending.epoch)) return;
		appShell.openScheduledPrompts(scheduleId);
	}

	function openFromFiles(): void {
		const epoch = actionEpoch();
		if (epoch === null) return;
		fromFiles = { epoch };
	}

	function createFromFiles(manifest: {
		executorId: string;
		projectPath: string;
		entry: string;
		helpers: string[];
	}): void {
		const pending = fromFiles;
		if (!pending || !isCurrent(pending.epoch)) return;
		fromFiles = null;
		const session = workflows.createManifestDraft(manifest);
		openEditor(session.id, pending.epoch);
	}

	function chooseImport(): void {
		if (actionEpoch() === null) return;
		importInput?.click();
	}

	function importProblem(problem: WorkflowSourceFileProblem): string {
		switch (problem.kind) {
			case 'too-large':
				return m.workflow_import_problem_too_large();
			case 'not-json':
				return m.workflow_import_problem_not_json();
			case 'not-bundle':
				return m.workflow_import_problem_not_bundle();
			case 'file-count':
				return m.workflow_import_problem_file_count({ max: WORKFLOW_MAX_BUNDLE_FILES });
			case 'invalid-path':
				return m.workflow_import_problem_invalid_path({ path: problem.path });
			case 'duplicate-path':
				return m.workflow_import_problem_duplicate_path({ path: problem.path });
			case 'not-text':
				return m.workflow_import_problem_not_text({ path: problem.path });
			case 'missing-entry':
				return m.workflow_import_problem_missing_entry();
			case 'over-limit':
				return m.workflow_import_problem_over_limit({ max: WORKFLOW_MAX_BUNDLE_BYTES });
		}
	}

	async function importSource(input: HTMLInputElement): Promise<void> {
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;
		const epoch = actionEpoch();
		if (epoch === null) return;
		const generation = transientGeneration;
		const originWindow = windowId;
		const current = (): boolean =>
			isCurrent(epoch) && transientGeneration === generation && windowId === originWindow;
		if (!current()) return;
		if (file.size > WORKFLOW_SOURCE_FILE_MAX_BYTES) {
			notifications.error(
				m.workflow_import_failed({ detail: importProblem({ kind: 'too-large' }) }),
			);
			return;
		}
		let text: string;
		try {
			text = await file.text();
		} catch {
			if (current()) notifications.error(m.workflow_library_action_import_read_failed());
			return;
		}
		if (!current()) return;
		const parsed = parseWorkflowSourceFile(text);
		if (!parsed.ok) {
			if (!current()) return;
			notifications.error(m.workflow_import_failed({ detail: importProblem(parsed.problem) }));
			return;
		}
		const session = workflows.importDraft(parsed.bundle);
		openEditor(session.id, epoch);
	}

	function changeRunOrigin(value: string): void {
		const epoch = actionEpoch();
		if (epoch === null) return;
		void workflows.setRunOrigin(runOrigins.find((origin) => origin === value));
	}

	function showNewerRuns(): void {
		if (actionEpoch() === null) return;
		void workflows.showNewerRuns();
	}

	function showOlderRuns(): void {
		if (actionEpoch() === null) return;
		void workflows.showOlderRuns();
	}
</script>

{#snippet runRow(run: WorkflowRun)}
	<li>
		<a
			href={appPath(workflowRunHref(run.runId))}
			class="library-row"
			data-workflow-library-run={run.runId}
			onclick={(event) => {
				if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
				event.preventDefault();
				openRunFromClick(run.runId);
			}}
		>
			<span class="min-w-0 break-words">{run.name}</span>
			<span class="flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground">
				<span>{runOriginLabel(run.origin.kind)}</span>
				{#if run.isDraftTest}<span>{m.workflow_run_draft_test()}</span>{/if}
				<span class="flex items-center gap-1.5"
					><span class="workflow-status-shape" data-tone={statusTone(run.status)} aria-hidden="true"
					></span>{runStatusLabel(run.status)}</span
				>
			</span>
		</a>
	</li>
{/snippet}

<section
	class="flex h-full min-w-0 flex-col bg-background"
	aria-label={m.workflow_sidebar_title()}
	data-workflow-library
>
	<header
		class="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-border px-4 py-3"
	>
		<h1 class="text-base font-semibold">{m.workflow_sidebar_title()}</h1>
		<div class="flex min-w-0 flex-wrap items-center gap-2">
			<label class="relative min-w-0">
				<Search
					class="pointer-events-none absolute start-2 top-2 size-3.5 text-muted-foreground"
					aria-hidden="true"
				/>
				<input
					type="search"
					bind:value={search}
					aria-label={m.workflow_library_search()}
					placeholder={m.workflow_library_search()}
					class="workflow-input w-44 max-w-full ps-7"
				/>
			</label>
			<button
				type="button"
				class="workflow-button"
				title={m.workflow_library_refresh()}
				aria-label={m.workflow_library_refresh()}
				disabled={!canInteract || catalog.loadingDefinitions || workflows.runListLoading}
				onclick={refresh}
				data-workflow-library-refresh
			>
				<RefreshCw class="size-3.5" aria-hidden="true" />
			</button>
			<button
				type="button"
				class="workflow-button"
				title={m.workflow_new()}
				disabled={!canInteract}
				onclick={newWorkflow}
				data-workflow-new
			>
				<Plus class="size-3.5" aria-hidden="true" />{m.workflow_library_action_new()}
			</button>
			<button
				type="button"
				class="workflow-button"
				title={m.workflow_from_files_title()}
				disabled={!canInteract}
				onclick={openFromFiles}
				data-workflow-from-files-open
			>
				<FileCode class="size-3.5" aria-hidden="true" />{m.workflow_library_action_from_files()}
			</button>
			<button
				type="button"
				class="workflow-button"
				title={m.workflow_import()}
				disabled={!canInteract}
				onclick={chooseImport}
				data-workflow-import
			>
				<FileUp class="size-3.5" aria-hidden="true" />{m.workflow_library_action_import()}
			</button>
			<input
				bind:this={importInput}
				type="file"
				accept=".json,application/json"
				class="hidden"
				tabindex="-1"
				aria-hidden="true"
				onchange={(event) => void importSource(event.currentTarget)}
				data-workflow-import-input
			/>
		</div>
	</header>
	<div class="min-h-0 flex-1 overflow-auto px-4 py-3">
		<div class="mx-auto grid max-w-4xl gap-5 pb-5">
			{#if draftError}<p class="text-xs text-destructive" role="alert">{draftError}</p>{/if}
			{#if shownTemplates.length > 0}
				<section aria-label={m.workflow_templates_title()}>
					<h2 class="mb-1 text-xs font-semibold text-muted-foreground">
						{m.workflow_templates_title()}
					</h2>
					<ul class="divide-y divide-border border-y border-border">
						{#each shownTemplates as { template, name } (template.id)}
							<li class="flex flex-wrap items-center justify-between gap-2 px-2 py-2 text-sm">
								<span class="flex min-w-0 items-center gap-2 break-words">
									{#if template.id === 'auto-review'}<GitPullRequest
											class="size-4 shrink-0"
											aria-hidden="true"
										/>
									{:else}<FileCode class="size-4 shrink-0" aria-hidden="true" />{/if}
									{name}
								</span>
								<button
									type="button"
									class="workflow-button"
									disabled={!canInteract}
									aria-label={m.workflow_template_use_named({ name })}
									data-workflow-template={template.id}
									onclick={() => openTemplate(template)}>{m.workflow_template_use()}</button
								>
							</li>
						{/each}
					</ul>
				</section>
			{/if}
			{#if shownDrafts.length > 0}
				<section aria-label={m.workflow_library_drafts()}>
					<h2 class="mb-1 text-xs font-semibold text-muted-foreground">
						{m.workflow_library_drafts()}
					</h2>
					<ul class="divide-y divide-border border-y border-border">
						{#each shownDrafts as draft (draft.id)}
							<li class="flex items-center gap-1">
								<button
									type="button"
									class="library-row min-w-0 flex-1"
									disabled={!canInteract}
									onclick={() => {
										const epoch = actionEpoch();
										if (epoch !== null) openDraft(draft.id, epoch);
									}}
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
									disabled={!canInteract || !draft.canCopy}
									onclick={() => duplicateDraft(draft.id)}
									title={m.workflow_duplicate_draft()}
									aria-label={m.workflow_duplicate_draft()}
									><Copy class="size-3.5" aria-hidden="true" /></button
								>
								{#if !draft.open}
									<button
										type="button"
										class="workflow-button"
										disabled={!canInteract}
										onclick={() => {
											const epoch = actionEpoch();
											if (epoch !== null) removingDraft = { id: draft.id, epoch };
										}}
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
				{:else if catalog.loadingDefinitions && catalog.definitions.length === 0}
					<p class="text-xs text-muted-foreground" role="status">{m.workflow_loading()}</p>
				{:else if catalog.definitions.length === 0}
					{#if catalog.error}
						<div class="flex flex-wrap items-center gap-2 text-xs">
							<p class="text-destructive" role="alert">{catalog.error}</p>
							<button
								type="button"
								class="workflow-button"
								disabled={catalog.loadingDefinitions}
								onclick={retryCatalog}>{m.workflow_retry()}</button
							>
						</div>
					{:else}<p class="text-xs text-muted-foreground">
							{m.workflow_library_action_saved_empty()}
						</p>{/if}
				{:else}
					{#if catalog.error}
						<div class="mb-2 flex flex-wrap items-center gap-2 text-xs">
							<p class="text-destructive" role="alert">{catalog.error}</p>
							<button
								type="button"
								class="workflow-button"
								disabled={catalog.loadingDefinitions}
								onclick={retryCatalog}>{m.workflow_retry()}</button
							>
						</div>
					{/if}
					{#if shownDefinitions.length === 0}<p class="text-xs text-muted-foreground">
							{m.workflow_library_no_matches()}
						</p>{/if}
					<ul
						class="divide-y divide-border border-y border-border"
						class:hidden={shownDefinitions.length === 0}
					>
						{#each shownDefinitions as definition (definition.definitionId)}
							{@const lastRun = lastRunByDefinition.get(definition.definitionId)}
							<li>
								<button
									type="button"
									class="library-row"
									data-workflow-library-definition={definition.definitionId}
									disabled={!canInteract}
									onclick={() => openDefinition(definition.definitionId)}
								>
									<span class="min-w-0 break-words">{definition.name}</span>
								</button>
								{#if lastRun}
									<button
										type="button"
										class="library-row ps-4 text-xs text-muted-foreground"
										disabled={!canInteract}
										onclick={() => openRunFromClick(lastRun.runId)}
									>
										{m.workflow_library_recent_outcome({ status: runStatusLabel(lastRun.status) })}
									</button>
								{/if}
								{#each schedulesByDefinition.get(definition.definitionId) ?? [] as schedule (schedule.id)}
									<div
										class="flex flex-wrap items-center gap-1 ps-4"
										data-workflow-library-schedule={schedule.id}
									>
										<button
											type="button"
											class="library-row min-w-0 flex-1 text-xs text-muted-foreground"
											disabled={!canInteract}
											onclick={() => viewSchedule(schedule.id)}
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
										{#if canInteract}
											<WorkflowScheduleReview
												scheduleId={schedule.id}
												onviewschedules={viewSchedule}
											/>
										{/if}
									</div>
								{/each}
							</li>
						{/each}
					</ul>
					{#if catalog.definitionsCursor}
						<button
							type="button"
							class="workflow-button mt-2"
							disabled={!canInteract || catalog.loadingDefinitions}
							onclick={loadMoreCatalog}>{m.workflow_load_more()}</button
						>
					{/if}
				{/if}
			</section>
			<section aria-label={m.workflow_runs_title()}>
				<div class="mb-1 flex flex-wrap items-center justify-between gap-2">
					<h2 class="text-xs font-semibold text-muted-foreground">{m.workflow_runs_title()}</h2>
					<select
						class="workflow-input"
						value={workflows.runOrigin ?? ''}
						aria-label={m.workflow_run_origin_filter()}
						disabled={!canInteract}
						onchange={(event) => changeRunOrigin(event.currentTarget.value)}
						data-workflow-run-origin-filter
					>
						<option value="">{m.workflow_run_origin_all()}</option>
						{#each runOrigins as origin (origin)}<option value={origin}
								>{runOriginLabel(origin)}</option
							>{/each}
					</select>
				</div>
				{#if !workflows.ownerReady}
					<p class="text-xs text-muted-foreground" role="status">{m.workflow_loading()}</p>
				{:else if workflows.runListError}<p class="text-xs text-destructive" role="alert">
						{workflows.runListError}
					</p>
				{:else if workflows.runListLoading && workflows.runList.length === 0}<p
						class="text-xs text-muted-foreground"
						role="status"
					>
						{m.workflow_loading()}
					</p>
				{:else if workflows.runList.length === 0}<p class="text-xs text-muted-foreground">
						{m.workflow_runs_page_empty()}
					</p>
				{:else if shownRuns.length === 0}<p class="text-xs text-muted-foreground">
						{m.workflow_library_no_matches()}
					</p>{/if}
				<ul
					class="divide-y divide-border border-y border-border"
					class:hidden={shownRuns.length === 0}
				>
					{#each runGroups.individual as run (run.runId)}
						{@render runRow(run)}
					{/each}
					{#each runGroups.automatic as group (group.definitionId)}
						<li>
							<details
								data-workflow-automatic-runs={group.definitionId}
								open={Boolean(workflows.runOrigin && workflows.runOrigin !== 'manual')}
							>
								<summary
									class="cursor-pointer break-words px-2 py-2 text-sm focus-visible:ring-2 focus-visible:ring-ring"
								>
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
					{#if workflows.hasNewerRuns}<button
							type="button"
							class="workflow-button"
							disabled={!canInteract}
							onclick={showNewerRuns}>{m.workflow_runs_newer()}</button
						>{/if}
					{#if workflows.hasOlderRuns}<button
							type="button"
							class="workflow-button"
							disabled={!canInteract}
							onclick={showOlderRuns}>{m.workflow_runs_older()}</button
						>{/if}
				</div>
			</section>
		</div>
	</div>
</section>

{#if visible && workflows.ownerReady && catalog.selectedDefinitionId}
	<WorkflowDefinitionDetails
		browser={catalog}
		onopendraft={openAsDraft}
		onstart={prepareStart}
		onconfigurepr={configurePr}
		onconfigureschedule={configureSchedule}
		onrestore={restoreDefinition}
		onclose={closeDetails}
	/>
{:else if visible && launching}
	{@const pendingLaunch = launching}
	<WorkflowSavedLaunch
		prepared={pendingLaunch.prepared}
		earlier={pendingLaunch.earlier}
		onstarted={(run) => started(run, pendingLaunch)}
		onclose={() => closeLaunch(pendingLaunch)}
	/>
{:else if visible && configuringPr}
	{@const pendingPr = configuringPr}
	{#await prTriggerSetup() then Setup}
		<Setup
			prepared={pendingPr.prepared}
			earlier={pendingPr.earlier}
			onstarted={(run) => startedFromPr(run, pendingPr)}
			onclose={() => closePr(pendingPr)}
		/>
	{/await}
{:else if visible && configuringSchedule}
	{#await scheduleSetup() then Setup}
		<Setup
			prepared={configuringSchedule.prepared}
			onclose={() => (configuringSchedule = null)}
			onviewschedules={viewScheduleFromDialog}
		/>
	{/await}
{:else if visible && fromFiles}
	<WorkflowFromFilesDialog oncreate={createFromFiles} onclose={() => (fromFiles = null)} />
{:else if visible && removingDraft}
	<WorkflowConfirmDialog
		title={m.workflow_close_draft_title()}
		description={m.workflow_library_action_remove_draft_description()}
		confirmLabel={m.workflow_remove_draft()}
		destructive
		onconfirm={removeDraft}
		onclose={() => (removingDraft = null)}
	/>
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
