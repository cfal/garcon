<script lang="ts">
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import FileCode from '@lucide/svelte/icons/file-code';
	import FileUp from '@lucide/svelte/icons/file-up';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import Plus from '@lucide/svelte/icons/plus';
	import Library from '@lucide/svelte/icons/library';
	import type { WorkflowRun } from '$shared/workflow-types';
	import { getNotifications, getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import { startVisibilityPolling } from '$lib/components/shared/visibility-polling';
	import {
		workflowEditorSurface,
		workflowRunSurface,
	} from '$lib/workspace/surface-types.js';
	import {
		WORKFLOW_MAX_BUNDLE_BYTES,
		WORKFLOW_MAX_BUNDLE_FILES,
	} from '$shared/workflow-types';
	import {
		WORKFLOW_SOURCE_FILE_MAX_BYTES,
		parseWorkflowSourceFile,
		type WorkflowSourceFileProblem,
	} from '$lib/workflows/source/workflow-source-file.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowFromFilesDialog from './WorkflowFromFilesDialog.svelte';
	import WorkflowDefinitionsDialog from './WorkflowDefinitionsDialog.svelte';
	import WorkflowPublishedLaunch from './WorkflowPublishedLaunch.svelte';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { runStatusLabel, statusTone } from './workflow-labels.js';
	import './workflows.css';

	const RUN_LIST_POLL_INTERVAL_MS = 15_000;
	let { onopenlibrary }: { onopenlibrary?: () => void } = $props();

	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const notifications = getNotifications();
	let expanded = $state(false);
	let opening = $state(false);
	let launching = $state.raw<WorkflowPreparedRevision | null>(null);
	let fromFiles = $state(false);
	let importInput = $state<HTMLInputElement | null>(null);

	$effect(() => {
		if (!expanded) return;
		return startVisibilityPolling({
			intervalMs: RUN_LIST_POLL_INTERVAL_MS,
			pollImmediately: true,
			poll: () => void workflows.refreshRunList(),
		});
	});

	function reportFailure(error: unknown): void {
		notifications.error(error instanceof Error ? error.message : m.workspace_open_failed());
	}

	function newWorkflow(): void {
		const session = workflows.createDraft();
		void workspace.openWorkflowSurface(workflowEditorSurface(session.id)).catch(reportFailure);
	}

	function openDefinitionAsDraft(prepared: WorkflowPreparedRevision): void {
		opening = false;
		const session = workflows.createDraftFromDefinition(prepared.revision, prepared.bundle);
		void workspace.openWorkflowSurface(workflowEditorSurface(session.id)).catch(reportFailure);
	}

	function startPublished(prepared: WorkflowPreparedRevision): void {
		opening = false;
		launching = prepared;
	}

	function startedPublished(run: WorkflowRun): void {
		launching = null;
		workflows.openRun(run.runId);
		void workflows.showLatestRuns();
		void workspace.openWorkflowSurface(workflowRunSurface(run.runId)).catch(reportFailure);
	}

	function createFromFiles(manifest: {
		executorId: string;
		projectPath: string;
		entry: string;
		helpers: string[];
	}): void {
		fromFiles = false;
		const session = workflows.createManifestDraft(manifest);
		void workspace.openWorkflowSurface(workflowEditorSurface(session.id)).catch(reportFailure);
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
		const parsed =
			file.size > WORKFLOW_SOURCE_FILE_MAX_BYTES
				? ({ ok: false, problem: { kind: 'too-large' } } as const)
				: parseWorkflowSourceFile(await file.text());
		if (!parsed.ok) {
			notifications.error(m.workflow_import_failed({ detail: importProblem(parsed.problem) }));
			return;
		}
		const session = workflows.importDraft(parsed.bundle);
		void workspace.openWorkflowSurface(workflowEditorSurface(session.id)).catch(reportFailure);
	}

	function openRun(runId: string): void {
		workflows.openRun(runId);
		void workspace.openWorkflowSurface(workflowRunSurface(runId)).catch(reportFailure);
	}
</script>

<section class="shrink-0 border-t border-border" aria-label={m.workflow_sidebar_title()} data-workflow-sidebar>
	<div class="flex items-center gap-0.5 px-2 py-1">
		<button
			type="button"
			class="flex min-w-0 flex-1 items-center gap-1 rounded px-1 py-1 text-left text-xs font-semibold text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-expanded={expanded}
			onclick={() => (expanded = !expanded)}
		>
			<ChevronRight class={['h-3.5 w-3.5 transition-transform', expanded && 'rotate-90']} aria-hidden="true" />
			{m.workflow_sidebar_title()}
		</button>
		{#if onopenlibrary}
			<button
				type="button"
				class="flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				aria-label={m.workflow_open_library()}
				title={m.workflow_open_library()}
				onclick={onopenlibrary}
				data-workflow-library-open
			>
				<Library class="size-3.5" aria-hidden="true" />
			</button>
		{/if}
		<button
			type="button"
			class="flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-label={m.workflow_new()}
			title={m.workflow_new()}
			disabled={!workflows.ownerReady}
			onclick={newWorkflow}
			data-workflow-new
		>
			<Plus class="h-3.5 w-3.5" aria-hidden="true" />
		</button>
		<button
			type="button"
			class="flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-label={m.workflow_from_files_title()}
			title={m.workflow_from_files_title()}
			disabled={!workflows.ownerReady}
			onclick={() => (fromFiles = true)}
			data-workflow-from-files-open
		>
			<FileCode class="h-3.5 w-3.5" aria-hidden="true" />
		</button>
		<button
			type="button"
			class="flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-label={m.workflow_open()}
			title={m.workflow_open()}
			disabled={!workflows.ownerReady}
			onclick={() => (opening = true)}
		>
			<FolderOpen class="h-3.5 w-3.5" aria-hidden="true" />
		</button>
		<button
			type="button"
			class="flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-label={m.workflow_import()}
			title={m.workflow_import()}
			disabled={!workflows.ownerReady}
			onclick={() => importInput?.click()}
			data-workflow-import
		>
			<FileUp class="h-3.5 w-3.5" aria-hidden="true" />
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
	{#if expanded}
		<div class="max-h-48 overflow-auto px-2 pb-2 text-xs">
			<div class="flex items-center justify-between gap-1">
				<h3 class="px-1 py-0.5 text-[11px] font-medium text-muted-foreground">{m.workflow_runs_title()}</h3>
				{#if workflows.runOrigin}
					<button class="workflow-button" type="button" onclick={() => void workflows.setRunOrigin(undefined)}>{m.workflow_run_origin_all()}</button>
				{/if}
			</div>
			{#if workflows.runListError}
				<p class="px-1 text-destructive" role="alert">{workflows.runListError}</p>
			{:else if workflows.runList.length === 0}
				<p class="px-1 text-muted-foreground">
					{#if workflows.runListLoading}
						{m.workflow_loading()}
					{:else if workflows.hasNewerRuns}
						{m.workflow_runs_page_empty()}
					{:else}
						{m.workflow_runs_empty()}
					{/if}
				</p>
			{/if}
			<ul>
				{#each workflows.runList as run (run.runId)}
					<li>
						<button
							type="button"
							class="flex w-full items-center gap-1.5 rounded px-1 py-1 text-left hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
							onclick={() => openRun(run.runId)}
							data-workflow-run-link={run.runId}
						>
							<span class="workflow-status-shape" data-tone={statusTone(run.status)} aria-hidden="true"></span>
							<span class="min-w-0 flex-1 truncate">{run.name}</span>
							<span class="shrink-0 text-muted-foreground">{runStatusLabel(run.status)}</span>
						</button>
					</li>
				{/each}
			</ul>
			{#if workflows.hasNewerRuns || workflows.hasOlderRuns}
				<div class="flex gap-1 px-1 pt-1" data-workflow-run-pages>
					{#if workflows.hasNewerRuns}
						<button type="button" class="workflow-button" onclick={() => void workflows.showNewerRuns()}
							>{m.workflow_runs_newer()}</button
						>
					{/if}
					{#if workflows.hasOlderRuns}
						<button type="button" class="workflow-button" onclick={() => void workflows.showOlderRuns()}
							>{m.workflow_runs_older()}</button
						>
					{/if}
				</div>
			{/if}
		</div>
	{/if}
</section>

{#if opening}
	<WorkflowDefinitionsDialog
		onopendraft={openDefinitionAsDraft}
		onstart={startPublished}
		onclose={() => (opening = false)}
	/>
{:else if fromFiles}
	<WorkflowFromFilesDialog oncreate={createFromFiles} onclose={() => (fromFiles = false)} />
{:else if launching}
	<WorkflowPublishedLaunch
		prepared={launching}
		onstarted={startedPublished}
		onclose={() => (launching = null)}
	/>
{/if}
