<script lang="ts">
	import type { JsonObject } from '$shared/json';
	import { onDestroy } from 'svelte';
	import type { WorkflowBundle, WorkflowPublishedIdentity, WorkflowRun } from '$shared/workflow-types';
	import { validateWorkflow } from '$lib/api/workflows.js';
	import { getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { workflowRunSurface, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import WorkflowSavedLaunch from './WorkflowSavedLaunch.svelte';

	let { previousInputs, run, published, bundle, presentation }: {
		previousInputs?: JsonObject;
		run: WorkflowRun;
		published: WorkflowPublishedIdentity;
		bundle: WorkflowBundle;
		presentation: WorkspaceWindowId | 'mobile';
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const controller = new AbortController();
	let prepared = $state.raw<WorkflowPreparedRevision | null>(null);
	let loading = $state(false);
	let error = $state<string | null>(null);

	onDestroy(() => controller.abort());

	async function prepare(): Promise<void> {
		if (loading) return;
		const revision = { ...published, name: run.name, bundleDigest: run.bundleDigest };
		const pinned = bundle;
		loading = true;
		error = null;
		try {
			const result = await validateWorkflow({ draftRevision: revision.revision, bundle: pinned }, controller.signal);
			if (controller.signal.aborted) return;
			if (!result.program || result.bundleDigest !== revision.bundleDigest || result.draftRevision !== revision.revision) {
				error = m.workflow_editor_action_prepare_unavailable();
				return;
			}
			prepared = { revision, bundle: pinned, program: result.program, diagnostics: result.diagnostics };
		} catch (cause) {
			if (!controller.signal.aborted) error = cause instanceof Error ? cause.message : String(cause);
		} finally {
			loading = false;
		}
	}

	async function started(next: WorkflowRun): Promise<void> {
		if (controller.signal.aborted) return;
		prepared = null;
		workflows.openRun(next.runId);
		try {
			await workspace.openWorkflowSurface(workflowRunSurface(next.runId), presentation === 'mobile' ? undefined : presentation);
		} catch (cause) {
			error = cause instanceof Error ? cause.message : String(cause);
		}
	}
</script>

<button type="button" class="workflow-button" disabled={loading} onclick={() => void prepare()}>
	{m.workflow_run_again()}
</button>
{#if error}<p role="alert" class="text-destructive">{error}</p>{/if}
{#if prepared}
	<WorkflowSavedLaunch {previousInputs} {prepared} onstarted={started} onclose={() => (prepared = null)} />
{/if}
