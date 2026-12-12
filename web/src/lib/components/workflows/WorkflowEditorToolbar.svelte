<script lang="ts">
	import CheckCheck from '@lucide/svelte/icons/check-check';
	import Download from '@lucide/svelte/icons/download';
	import Rocket from '@lucide/svelte/icons/rocket';
	import Upload from '@lucide/svelte/icons/upload';
	import type { WorkflowRun } from '$shared/workflow-types';
	import { getNotifications, getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import { downloadWorkflowSourceFile } from '$lib/workflows/source/workflow-source-file.js';
	import { workflowRunSurface, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowLaunchDialog from './WorkflowLaunchDialog.svelte';
	import WorkflowPublishDialog from './WorkflowPublishDialog.svelte';

	let {
		session,
		presentation,
		visible,
	}: {
		session: WorkflowDraftSession;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const notifications = getNotifications();
	let dialog = $state<'publish' | 'launch' | null>(null);
	const validation = $derived(session.validation);
	const current = $derived(validation.isCurrent(session.bundle));
	const errorCount = $derived(validation.errorCount);
	const warningCount = $derived(validation.diagnostics.length - errorCount);
	const manifest = $derived(session.manifest);
	const statusText = $derived.by(() => {
		if (manifest) {
			if (manifest.capturing) return m.workflow_capture_running();
			if (!manifest.bundle) {
				return manifest.failure ? m.workflow_validation_capture_failed() : m.workflow_validation_not_captured();
			}
			if (manifest.stale) return m.workflow_capture_stale();
		}
		if (validation.status === 'failed') return m.workflow_validation_failed();
		if (validation.status === 'pending') return m.workflow_validation_checking();
		if (!current) return m.workflow_validation_not_checked();
		if (errorCount > 0) return m.workflow_validation_errors({ count: errorCount });
		if (warningCount > 0) return m.workflow_validation_warnings({ count: warningCount });
		return m.workflow_validation_ok();
	});

	$effect(() => {
		if (!visible) dialog = null;
	});

	function startedRun(run: WorkflowRun): void {
		dialog = null;
		workflows.openRun(run.runId);
		void workflows.showLatestRuns();
		const windowId = presentation === 'mobile' ? undefined : presentation;
		void workspace
			.openWorkflowSurface(workflowRunSurface(run.runId), windowId)
			.catch((error) =>
				notifications.error(error instanceof Error ? error.message : m.workspace_open_failed()),
			);
	}

	function launchInputs() {
		return session.scenario.inputsFor(session.validation.result?.response.program?.inputs ?? null);
	}
</script>

<div class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-1.5" data-workflow-editor-toolbar>
	<input
		class="workflow-input min-w-0 max-w-64 flex-1"
		aria-label={m.workflow_name_label()}
		placeholder={validation.result?.response.program?.name || m.workflow_untitled()}
		value={session.title}
		oninput={(event) => session.setTitle(event.currentTarget.value)}
	/>
	<span
		class="text-xs"
		class:text-destructive={errorCount > 0 || validation.status === 'failed' || manifest?.failure}
		class:text-muted-foreground={errorCount === 0 && validation.status !== 'failed' && !manifest?.failure}
		role="status"
		data-workflow-validation-status
	>
		{statusText}
	</span>
	{#if validation.status === 'failed' && validation.error}
		<span class="sr-only">{validation.error}</span>
	{/if}
	{#if session.persistFailed}
		<span role="alert" class="text-xs text-destructive" data-workflow-persist-failed>
			{session.persistResult === 'conflict' ? m.workflow_persist_conflict() : m.workflow_persist_failed()}
		</span>
	{/if}
	<div class="ml-auto flex items-center gap-1.5">
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canCheck}
			onclick={() => session.checkNow()}
		>
			<CheckCheck class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_validate()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canCheck}
			title={session.canCheck ? m.workflow_export() : m.workflow_export_recapture()}
			onclick={() => downloadWorkflowSourceFile(session.bundle, session.displayName)}
			data-workflow-export
		>
			<Download class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_export()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canLaunch}
			onclick={() => (dialog = 'publish')}
			data-workflow-publish
		>
			<Upload class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_publish()}
		</button>
		<button
			type="button"
			class="workflow-button"
			disabled={!session.canLaunch}
			onclick={() => (dialog = 'launch')}
			data-workflow-test-draft
		>
			<Rocket class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_test_draft()}
		</button>
	</div>
</div>

{#if visible && dialog === 'publish'}
	<WorkflowPublishDialog {session} onclose={() => (dialog = null)} />
{:else if visible && dialog === 'launch'}
	<WorkflowLaunchDialog
		title={m.workflow_test_draft_title()}
		source={() => ({ draft: { bundle: session.bundle } })}
		inputs={launchInputs}
		lastSimulationDigest={session.simulation.result?.response.bundleDigest ?? null}
		receipt={session.startReceipt}
		onstarted={startedRun}
		onclose={() => (dialog = null)}
	/>
{/if}
