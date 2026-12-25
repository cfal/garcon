<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { getScheduledPrompts, getWorkflowWorkspace } from '$lib/context';
	import { workflowDefinitionApi } from '$lib/workflows/definitions/workflow-definition-api.js';
	import {
		loadPinnedWorkflowBundle,
		type WorkflowPreparedRevision,
	} from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import type { WorkflowSaveHeads } from '$lib/workflows/triggers/workflow-save-heads.svelte.js';
	import { lazyRenderer } from '$lib/utils/lazy-renderer.js';
	import { isAbortError } from '$lib/utils/is-abort-error.js';
	import LazyDialog from '$lib/components/shared/LazyDialog.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { triggerErrorText } from './workflow-labels.js';
	import './workflows.css';

	let {
		scheduleId,
		onviewschedules,
	}: {
		scheduleId: string;
		onviewschedules?: (id?: string) => void;
	} = $props();

	const workflows = getWorkflowWorkspace();
	const schedules = getScheduledPrompts();
	const scheduleDialog = lazyRenderer(() => import('./WorkflowScheduleUpdateDialog.svelte'));
	const schedule = $derived(schedules.prompts.find((prompt) => prompt.id === scheduleId) ?? null);
	const workflowTarget = $derived(
		schedule?.target.type === 'published-workflow' ? schedule.target : null,
	);
	const definitionId = $derived(workflowTarget?.definitionId ?? null);
	const pinnedRevision = $derived(workflowTarget?.revision ?? null);
	const reviewable = $derived(workflowTarget !== null && workflowTarget.remainingFirings > 0);
	const heads = $derived(workflows.saveHeads ?? null);
	const ownerReady = $derived(workflows.ownerReady);
	const selectionKey = $derived(
		definitionId === null || pinnedRevision === null
			? null
			: `${scheduleId}\u0000${definitionId}\u0000${pinnedRevision}`,
	);
	const status = $derived.by(() => {
		if (!ownerReady || !heads || definitionId === null || pinnedRevision === null) return null;
		return heads.status(definitionId, pinnedRevision);
	});
	let reviewing = $state.raw<WorkflowPreparedRevision | null>(null);
	let reviewLoading = $state(false);
	let reviewError = $state<string | null>(null);
	let disposed = false;
	let generation = 0;
	let request: AbortController | null = null;

	function resetReview(): void {
		generation += 1;
		request?.abort();
		request = null;
		reviewLoading = false;
		reviewError = null;
		reviewing = null;
	}

	onDestroy(() => {
		disposed = true;
		resetReview();
	});

	$effect(() => {
		const key = selectionKey;
		const currentHeads = heads;
		const id = definitionId;
		if (key === null || !ownerReady || !currentHeads || id === null) return;
		const stop = untrack(() => currentHeads.observe(id));
		return () => {
			stop();
			resetReview();
		};
	});

	interface ReviewCapture {
		readonly generation: number;
		readonly heads: WorkflowSaveHeads;
		readonly scheduleId: string;
		readonly definitionId: string;
		readonly pinnedRevision: number;
		readonly signal: AbortSignal;
	}

	function selectionValid(captured: ReviewCapture): boolean {
		if (
			disposed ||
			captured.signal.aborted ||
			captured.generation !== generation ||
			!ownerReady ||
			heads !== captured.heads ||
			scheduleId !== captured.scheduleId ||
			definitionId !== captured.definitionId ||
			pinnedRevision !== captured.pinnedRevision
		) {
			return false;
		}
		const current = schedules.prompts.find((prompt) => prompt.id === captured.scheduleId);
		return (
			current?.target.type === 'published-workflow' &&
			current.target.definitionId === captured.definitionId &&
			current.target.revision === captured.pinnedRevision &&
			current.target.remainingFirings > 0
		);
	}

	async function openReview(): Promise<void> {
		const currentHeads = heads;
		const id = definitionId;
		const pinned = pinnedRevision;
		if (
			!ownerReady ||
			!currentHeads ||
			id === null ||
			pinned === null ||
			!reviewable ||
			reviewLoading ||
			reviewing ||
			status !== 'earlier'
		) {
			return;
		}
		const capturedGeneration = ++generation;
		request?.abort();
		const controller = new AbortController();
		request = controller;
		reviewLoading = true;
		reviewError = null;
		const captured: ReviewCapture = {
			generation: capturedGeneration,
			heads: currentHeads,
			scheduleId,
			definitionId: id,
			pinnedRevision: pinned,
			signal: controller.signal,
		};
		try {
			const latest = await currentHeads.refreshForReview(id);
			if (!selectionValid(captured)) return;
			if (!latest || latest.definitionId !== id || latest.revision <= pinned) return;
			if (!currentHeads.isCurrent(latest)) {
				reviewError = m.workflow_schedule_status_unavailable();
				return;
			}
			const bundle = await loadPinnedWorkflowBundle(
				workflowDefinitionApi.bundle,
				latest.bundleDigest,
				controller.signal,
			);
			if (!selectionValid(captured)) return;
			const validation = await workflowDefinitionApi.validate(
				{ draftRevision: latest.revision, bundle },
				controller.signal,
			);
			if (!selectionValid(captured)) return;
			if (!currentHeads.isCurrent(latest)) {
				reviewError = m.workflow_schedule_status_unavailable();
				return;
			}
			reviewing = {
				revision: latest,
				bundle,
				program: validation.program ?? null,
				diagnostics: validation.diagnostics,
			};
		} catch (error) {
			if (
				!controller.signal.aborted &&
				!isAbortError(error) &&
				capturedGeneration === generation
			) {
				reviewError = triggerErrorText(error);
			}
		} finally {
			if (request === controller) {
				request = null;
				if (capturedGeneration === generation) reviewLoading = false;
			}
		}
	}

	function retry(): void {
		const currentHeads = heads;
		const id = definitionId;
		if (!ownerReady || !currentHeads || id === null) return;
		reviewError = null;
		void currentHeads.refresh(id).catch(() => null);
	}

	function handleViewSchedules(id?: string): void {
		resetReview();
		onviewschedules?.(id);
	}
</script>

{#if status !== null && selectionKey !== null}
	<div
		class="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs"
		data-slot="workflow-schedule-review"
		data-workflow-schedule-status={reviewLoading ? 'loading' : status}
	>
		{#if reviewLoading}
			<span role="status" class="text-muted-foreground" data-slot="workflow-schedule-status"
				>{m.workflow_schedule_status_checking()}</span
			>
			<button
				type="button"
				class="workflow-button"
				disabled
				data-workflow-schedule-review-update>{m.workflow_schedule_status_opening()}</button
			>
		{:else if status === 'checking'}
			<span role="status" class="text-muted-foreground" data-slot="workflow-schedule-status"
				>{m.workflow_schedule_status_checking()}</span
			>
		{:else if status === 'current'}
			<span
				role="status"
				class="inline-flex items-center gap-1 text-muted-foreground"
				data-slot="workflow-schedule-status"
			>
				<span class="workflow-status-shape" data-tone="success" aria-hidden="true"></span>
				{m.workflow_schedule_status_current()}
			</span>
		{:else if status === 'earlier'}
			<span
				role="status"
				class="inline-flex items-center gap-1 font-medium text-status-warning-foreground"
				data-slot="workflow-schedule-status"
			>
				<span class="workflow-status-shape" data-tone="warning" aria-hidden="true"></span>
				{m.workflow_schedule_status_earlier()}
			</span>
			{#if reviewable}
				<button
					type="button"
					class="workflow-button"
					disabled={reviewing !== null}
					data-workflow-schedule-review-update
					onclick={() => void openReview()}>{m.workflow_schedule_status_review()}</button
				>
			{/if}
		{:else}
			<span
				role="status"
				class="inline-flex items-center gap-1 text-muted-foreground"
				data-slot="workflow-schedule-status"
			>
				<span class="workflow-status-shape" aria-hidden="true"></span>
				{m.workflow_schedule_status_unavailable()}
			</span>
			<button
				type="button"
				class="workflow-button"
				data-workflow-schedule-review-retry
				onclick={retry}>{m.workflow_schedule_status_retry()}</button
			>
		{/if}
		{#if reviewError}
			<span role="alert" class="text-destructive" data-slot="workflow-schedule-review-error"
				>{reviewError}</span
			>
		{/if}
	</div>
{/if}

{#if reviewing && status !== null && selectionKey !== null}
	{@const prepared = reviewing}
	<LazyDialog
		load={scheduleDialog}
		label={m.workflow_schedule_review_title({ name: prepared.revision.name })}
		onClose={resetReview}
	>
		{#snippet children(Dialog)}
			<Dialog
				{prepared}
				{scheduleId}
				onclose={resetReview}
				onviewschedules={handleViewSchedules}
			/>
		{/snippet}
	</LazyDialog>
{/if}
