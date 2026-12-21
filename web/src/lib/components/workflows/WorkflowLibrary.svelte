<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import WorkflowRunDefaults from './WorkflowRunDefaults.svelte';
	import Sliders from '@lucide/svelte/icons/sliders-horizontal';
	import WorkflowSaveDialog from './WorkflowSaveDialog.svelte';
	import { createRandomId } from '$lib/utils/random-id.js';
	import { deleteWorkflowDefinition } from '$lib/api/workflows.js';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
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
		WORKFLOW_MAX_BUNDLE_BYTES,
		WORKFLOW_MAX_BUNDLE_FILES,
		type WorkflowDefinition,
		type WorkflowDeleteDefinitionRequest,
		type WorkflowRun,
	} from '$shared/workflow-types';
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
		workflowEditorSurface,
		workflowRunSurface,
		type PresentationHostId,
	} from '$lib/workspace/surface-types.js';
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
	const appShell = getAppShell();
	const schedules = getScheduledPrompts();
	const workspace = getWorkspaceCoordinator();
	const workspaceContext = getWorkspaceContext();
	const notifications = getNotifications();

	interface DialogAttempt {
		readonly prepared: WorkflowPreparedRevision;
		readonly earlier: boolean;
		readonly epoch: number;
		readonly windowId: string | undefined;
		readonly generation: number;
	}
	let search = $state('');
	let launching = $state.raw<DialogAttempt | null>(null);
	let saving = $state.raw<{
		session: WorkflowDraftSession;
		action: 'import' | 'duplicate' | 'defaults';
		program?: WorkflowPreparedRevision['program'];
	} | null>(null);
	let deleting = $state.raw<{
		name: string;
		request: WorkflowDeleteDefinitionRequest;
		epoch: number;
	} | null>(null);
	let preparing = $state(false);
	let removingDraft = $state.raw<{ id: string; epoch: number } | null>(null);
	let draftError = $state<string | null>(null);
	let importInput = $state<HTMLInputElement | null>(null);
	let catalog = $state.raw(createCatalog());
	let catalogOwnerEpoch = untrack(() => workflows.ownerEpoch);
	let lastSaveEpoch = untrack(() => workflows.saveEpoch);
	let selectedEpoch: number | null = null;
	let disposed = false;
	let transientGeneration = 0;

	const searchText = $derived(search.trim().toLocaleLowerCase());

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

	const windowId = $derived(presentation === 'mobile' ? undefined : presentation);
	const canInteract = $derived(visible && workflows.ownerReady && !preparing);

	onMount(() => () => {
		disposed = true;
		closeSave();
		catalog.dispose();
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
		closeSave();
		deleting = null;
		preparing = false;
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
		workflows.showEditor(draftId);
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
		workflows.closeLibrary();
		workflows.openRun(runId);
		void workspace
			.openWorkflowSurface(workflowRunSurface(runId), windowId)
			.catch((error) => reportFailure(error, epoch));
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

	function attemptCurrent(attempt: DialogAttempt): boolean {
		return (
			isCurrent(attempt.epoch) &&
			transientGeneration === attempt.generation &&
			windowId === attempt.windowId
		);
	}

	function started(run: WorkflowRun, attempt: DialogAttempt): void {
		if (launching !== attempt) return;
		launching = null;
		if (attemptCurrent(attempt)) openRun(run.runId, attempt.epoch);
	}

	function closeLaunch(attempt: DialogAttempt): void {
		if (launching === attempt) launching = null;
	}

	function viewSchedule(scheduleId?: string): void {
		if (actionEpoch() === null) return;
		workflows.closeLibrary();
		appShell.openScheduledPrompts(scheduleId);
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
		session.setTitle(file.name.replace(/\.json$/i, ''));
		saving = { session, action: 'import' };
	}
	function closeSave(): void {
		const pending = saving;
		saving = null;
		if (
			!pending ||
			pending.session.publishing ||
			pending.session.publishReceipt.pending ||
			workflows.draft(pending.session.id) !== pending.session
		)
			return;
		const id = pending.session.id;
		workflows.disposeSurface(workflowEditorSurface(id));
		workflows.removeClosedDraft(id);
	}

	async function deleteDefinition(): Promise<boolean> {
		const pending = deleting;
		if (!pending || !isCurrent(pending.epoch)) return false;
		try {
			await deleteWorkflowDefinition(pending.request);
			if (isCurrent(pending.epoch)) workflows.invalidateDefinitionCatalog();
			return true;
		} catch (error) {
			reportFailure(error, pending.epoch);
			return false;
		}
	}

	async function quickAction(
		definition: WorkflowDefinition,
		action: 'edit' | 'duplicate' | 'run' | 'defaults',
	): Promise<void> {
		const epoch = actionEpoch();
		if (epoch === null || preparing) return;
		const current = catalog;
		const generation = transientGeneration;
		const active = () =>
			isCurrent(epoch) && generation === transientGeneration && current === catalog;
		selectedEpoch = epoch;
		preparing = true;
		await current.selectDefinition(definition.definitionId, { prepareHead: false });
		if (!active()) return;
		const head = current.selectedDefinition;
		if (head && !current.error) await current.selectRevision(head);
		if (!active()) return;
		preparing = false;
		const prepared = current.prepared;
		if (!current.ready || !prepared) return;
		if (action === 'edit') return openAsDraft(prepared, false);
		if (action === 'duplicate' || action === 'defaults') {
			closeDetails();
			const session = workflows.createDraftFromDefinition(
				prepared.revision,
				prepared.bundle,
				action === 'duplicate',
			);
			saving = { session, action, program: prepared.program };
			return;
		}
		if (!prepared.program || prepared.diagnostics.some((d) => d.severity === 'error')) return;
		prepareStart(prepared, false);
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
						bind:value={search}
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
					disabled={!canInteract || catalog.loadingDefinitions}
					onclick={refresh}
					data-workflow-library-refresh
				>
					<RefreshCw class="size-3.5" aria-hidden="true" />
				</button>
			</div>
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
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				title={m.workflow_new()}
				disabled={!canInteract}
				onclick={newWorkflow}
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
				onchange={(event) => void importSource(event.currentTarget)}
				data-workflow-import-input
			/>
		</div>
	</header>
	<div class="min-h-0 flex-1 overflow-auto px-4 py-3">
		<div class="mx-auto grid max-w-4xl gap-5 pb-5">
			{#if draftError}<p class="text-xs text-destructive" role="alert">{draftError}</p>{/if}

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
							<li>
								<div class="saved-workflow">
									<button
										type="button"
										class="saved-name text-start text-sm font-semibold hover:underline"
										disabled={!canInteract}
										onclick={() => quickAction(definition, 'edit')}>{definition.name}</button
									>

									<button
										type="button"
										class="saved-history text-xs text-muted-foreground hover:underline"
										data-workflow-library-definition={definition.definitionId}
										disabled={!canInteract}
										onclick={() => openDefinition(definition.definitionId)}
										>{m.workflow_launch_revision({ revision: definition.revision })} · {m.workflow_detail_history()}</button
									>
									<button
										type="button"
										class="saved-runs text-xs text-primary hover:underline"
										disabled={!canInteract}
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
											disabled={!canInteract}
											onclick={() => quickAction(definition, 'edit')}
											><Pencil
												class="size-3.5"
												aria-hidden="true"
											/>{m.workflow_library_edit()}</button
										>
										<button
											type="button"
											class="workflow-button workflow-button-primary"
											disabled={!canInteract}
											onclick={() => quickAction(definition, 'run')}
											><Play
												class="size-3.5"
												aria-hidden="true"
											/>{m.workflow_editor_action_run()}</button
										>
										<DropdownMenu>
											<DropdownMenuTrigger
												class="workflow-button"
												disabled={!canInteract}
												aria-label={m.workflow_library_more({ name: definition.name })}
												><Ellipsis class="size-4" /></DropdownMenuTrigger
											>
											<DropdownMenuContent align="end">
												<DropdownMenuItem onSelect={() => void quickAction(definition, 'duplicate')}
													><Copy class="size-4" />{m.workflow_library_duplicate()}</DropdownMenuItem
												>
												<DropdownMenuItem onSelect={() => void quickAction(definition, 'defaults')}
													><Sliders class="size-4" />{m.workflow_run_defaults()}</DropdownMenuItem
												>
												<DropdownMenuItem
													class="text-destructive"
													onSelect={() => {
														deleting = {
															name: definition.name,
															epoch: workflows.ownerEpoch,
															request: {
																definitionId: definition.definitionId,
																expectedHead: definition.revision,
																requestId: createRandomId(),
															},
														};
													}}
													><Trash2 class="size-4" />{m.workflow_library_delete()}</DropdownMenuItem
												>
											</DropdownMenuContent>
										</DropdownMenu>
									</div>
								</div>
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
		</div>
	</div>
</section>

{#if visible && workflows.ownerReady && !preparing && catalog.selectedDefinitionId}
	<WorkflowDefinitionDetails
		browser={catalog}
		onopendraft={openAsDraft}
		onstart={prepareStart}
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
{:else if visible && saving}
	{@const pending = saving}
	<WorkflowSaveDialog
		session={pending.session}
		action={pending.action === 'defaults' ? undefined : pending.action}
		onsaved={() => {}}
		onclose={closeSave}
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
{:else if visible && deleting}
	<WorkflowConfirmDialog
		title={m.workflow_library_delete()}
		description={m.workflow_library_delete_scope({ name: deleting.name })}
		confirmLabel={m.workflow_library_delete()}
		destructive
		onconfirm={deleteDefinition}
		onclose={() => (deleting = null)}
	/>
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
