<script lang="ts">
	import type { JsonObject } from '$shared/json';
	import { onDestroy } from 'svelte';
	import type {
		WorkflowBudget,
		WorkflowTarget,
		WorkflowBundle,
		WorkflowPublishedIdentity,
		WorkflowRun,
	} from '$shared/workflow-types';
	import { validateWorkflow } from '$lib/api/workflows.js';
	import { getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { WorkflowStartReceipt } from '$lib/workflows/launch/workflow-launch.svelte.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { workflowRunSurface, type WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import { loadPinnedRevision } from './workflow-schedule-update.js';
	import WorkflowSavedLaunch from './WorkflowSavedLaunch.svelte';

	let {
		previousInputs,
		previousTarget,
		previousBudget,
		run,
		published,
		bundle,
		presentation,
	}: {
		previousInputs?: JsonObject;
		previousTarget: WorkflowTarget;
		previousBudget: WorkflowBudget;
		run: WorkflowRun;
		published: WorkflowPublishedIdentity;
		bundle: WorkflowBundle;
		presentation: WorkspaceWindowId | 'mobile';
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const controller = new AbortController();
	let prepared = $state.raw<WorkflowPreparedRevision | null>(null);
	let earlier = $state(false);
	let recovery = $state.raw<{ receipt: WorkflowStartReceipt; requestId: string } | null>(null);
	const unavailable = $derived(
		prepared && recovery && !recovery.receipt.isRecorded(recovery.requestId),
	);
	let loading = $state(false);
	let error = $state<string | null>(null);

	onDestroy(() => controller.abort());

	async function prepare(): Promise<void> {
		if (loading) return;
		prepared = null;
		recovery = null;
		const revision = { ...published, name: run.name, bundleDigest: run.bundleDigest };
		const pinned = bundle;
		const heads = workflows.saveHeads;
		loading = true;
		error = null;
		try {
			const result = await validateWorkflow(
				{ draftRevision: revision.revision, bundle: pinned },
				controller.signal,
			);
			if (controller.signal.aborted) return;
			if (
				!result.program ||
				result.bundleDigest !== revision.bundleDigest ||
				result.draftRevision !== revision.revision
			) {
				error = m.workflow_editor_action_prepare_unavailable();
				return;
			}
			const head = await heads.refreshForReview(revision.definitionId);
			if (controller.signal.aborted || heads !== workflows.saveHeads) return;
			earlier = heads.status(revision.definitionId, revision.revision) === 'earlier';
			if (!head || !heads.isCurrent(head) || (!earlier && !heads.isCurrent(revision))) {
				const receipt = workflows.publishedStartReceipt(revision.definitionId, revision.revision);
				receipt.refresh();
				const pending = receipt.pending;
				if (!pending) {
					error = m.workflow_editor_action_prepare_unavailable();
					return;
				}
				recovery = { receipt, requestId: pending.requestId };
			}
			const pinnedSave = earlier && !recovery
				? await loadPinnedRevision(workflowDefinitionApi, revision.definitionId, revision.revision, controller.signal).catch(() => null)
				: head;
			if (controller.signal.aborted || heads !== workflows.saveHeads) return;
			const savedByChatId = pinnedSave?.revision === revision.revision && pinnedSave.bundleDigest === revision.bundleDigest
				? pinnedSave.savedByChatId : undefined;
			prepared = {
				revision: { ...revision, savedByChatId, name: head?.name ?? revision.name },
				bundle: pinned,
				program: result.program,
				diagnostics: result.diagnostics,
			};
		} catch (cause) {
			if (!controller.signal.aborted)
				error = cause instanceof Error ? cause.message : String(cause);
		} finally {
			loading = false;
		}
	}

	async function started(next: WorkflowRun): Promise<void> {
		if (controller.signal.aborted) return;
		prepared = null;
		try {
			await workspace.openWorkflowSurface(
				workflowRunSurface(next.runId),
				presentation === 'mobile' ? undefined : presentation,
			);
		} catch (cause) {
			error = cause instanceof Error ? cause.message : String(cause);
		}
	}
</script>

<button type="button" class="workflow-button" disabled={loading} onclick={() => void prepare()}>
	{m.workflow_run_again()}
</button>
{#if error}<p role="alert" class="text-destructive">{error}</p>{/if}
{#if unavailable}
	<p role="alert" class="text-destructive">{m.workflow_editor_action_prepare_unavailable()}</p>
{:else if prepared}
	<WorkflowSavedLaunch
		{earlier}
		{previousInputs}
		{previousTarget}
		{previousBudget}
		{prepared}
		onstarted={started}
		onclose={() => (prepared = null)}
	/>
{/if}
