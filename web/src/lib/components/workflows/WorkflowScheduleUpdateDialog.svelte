<script lang="ts">
	import WorkflowSavedSource from './WorkflowSavedSource.svelte';
	import { onMount, untrack } from 'svelte';
	import { getExecutors, getModelCatalog, getScheduledPrompts, getWorkflowWorkspace } from '$lib/context';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowTarget } from '$shared/workflow-types';
	import { MAX_WORKFLOW_SCHEDULE_INPUT_BYTES } from '$shared/scheduled-prompts';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { WorkflowScheduleUpdateState } from './workflow-schedule-update-state.svelte.js';
	import { displayWorkflowInputValue } from './workflow-schedule-update.js';
	import { formatScheduledDate, formatScheduledInstant } from '$lib/scheduling/local-schedule';
	import { scheduledRunOutcomeLabel } from '$lib/scheduling/schedule-labels';
	import WorkflowLaunchInputs from './WorkflowLaunchInputs.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowBundleDiff from './WorkflowBundleDiff.svelte';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';
	import WorkflowTargetFields from './WorkflowTargetFields.svelte';

	let { prepared, onclose, onviewschedules, scheduleId }: {
		prepared: WorkflowPreparedRevision;
		onclose: () => void;
		onviewschedules: (scheduleId?: string) => void;
		scheduleId: string;
	} = $props();

	const review = untrack(() => new WorkflowScheduleUpdateState({
		prepared,
		schedules: getScheduledPrompts(),
		heads: getWorkflowWorkspace().saveHeads,
		executors: getExecutors(),
		catalog: getModelCatalog(),
		get scheduleId() { return scheduleId; },
		onviewschedules: (id) => onviewschedules(id),
	}));
	review.observeHead();
	onMount(() => review.mount());
</script>

{#snippet modelRoute(selection: WorkflowTarget['modelSpec'])}
	{#if selection}
		<span class="block">{selection.model}</span>
		{#if selection.apiProviderId}<span class="block">{m.workflow_preview_provider({ provider: selection.apiProviderId })}</span>{/if}
		{#if selection.modelEndpointId}<span class="block">{m.workflow_preview_endpoint({ endpoint: selection.modelEndpointId })}</span>{/if}
		{#if selection.thinkingMode}<span class="block">{m.workflow_preview_thinking({ mode: selection.thinkingMode })}</span>{/if}
	{:else}
		{m.workflow_run_defaults()} {m.workflow_preview_inherited()}
	{/if}
{/snippet}

<Dialog.Root open requestClose={() => { if (!review.savePending) onclose(); }}>
	<Dialog.Content class="max-h-[calc(var(--app-height,100dvh)*0.9)] overflow-auto sm:max-w-3xl" data-workflow-schedule-dialog data-workflow-schedule-review>
		<Dialog.Header>
			<Dialog.Title>{m.workflow_schedule_review_title({ name: review.titleName })}</Dialog.Title>
			<Dialog.Description>{m.workflow_schedule_review_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="grid min-w-0 gap-3 text-xs">
			<WorkflowSavedSource prepared={review.reviewed} />
			{#if review.checking}<p role="status">{m.workflow_schedule_review_checking()}</p>{/if}
			{#if review.headChanged}
				<div class="space-y-1">
					<p role="alert" class="text-destructive" data-workflow-schedule-stale>{m.workflow_schedule_review_head_changed()}</p>
					<button type="button" class="workflow-button" disabled={review.reloadPending || review.savePending || review.saveUnknown || review.checking}
						data-workflow-schedule-reload onclick={() => void review.reloadLatest()}>
						{review.reloadPending ? m.workflow_save_dialog_reloading_latest() : m.workflow_editor_action_reload_latest()}
					</button>
					{#if review.reloadError}<p role="alert" class="text-destructive" data-workflow-schedule-reload-error>{review.reloadError}</p>{/if}
				</div>
			{:else if review.headUnavailable}<p role="alert" class="text-destructive">{m.workflow_schedule_review_head_unavailable()}</p>{/if}
			{#if review.scheduleConflict}<p role="alert" class="text-destructive">{m.workflow_schedule_review_changed()}</p>{/if}
			{#if review.previewDrifted}<p role="alert" class="text-destructive" data-workflow-schedule-drifted>{m.workflow_schedule_review_collection_changed()}</p>{/if}
			{#if review.scheduleAdvanced}<p role="status">{m.workflow_schedule_review_schedule_advanced()}</p>{/if}
			{#if review.scheduleLoading}
				<p role="status">{m.workflow_loading()}</p>
			{:else if review.scheduleIssue === 'missing'}
				<p role="alert" class="text-destructive">{m.workflow_schedule_not_listed()}</p>
			{:else if review.scheduleIssue === 'exhausted'}
				<p role="alert" class="text-destructive">{m.workflow_schedule_review_exhausted()}</p>
			{:else if review.scheduleIssue === 'definition-mismatch'}
				<p role="alert" class="text-destructive">{m.workflow_schedule_review_definition_changed()}</p>
			{:else if review.scheduleIssue !== null}
				<p role="alert" class="text-destructive">{m.workflow_schedule_review_unavailable()}</p>
			{:else if review.stored}
				<section class="min-w-0 space-y-1" aria-label={m.workflow_schedule_review_locked()}>
					<h3 class="font-medium">{m.workflow_schedule_review_locked()}</h3>
					<p>{m.workflow_schedule_review_locked_note()}</p>
					<p>{m.workflow_schedule_review_name()}: {review.stored.name ?? m.workflow_schedule_review_name_unset()}</p>
					<p>{m.workflow_schedule_review_state()}: {review.stored.enabled ? m.workflow_schedule_review_enabled() : m.workflow_schedule_review_paused()}</p>
					<div class="overflow-auto">
						<table class="w-full border-collapse text-left">
							<caption class="sr-only">{m.workflow_schedule_review_locked()}</caption>
							<thead>
								<tr class="border-b border-border text-muted-foreground">
									<th class="py-1 pr-2 font-medium"></th>
									<th class="py-1 pr-2 font-medium">{m.workflow_schedule_review_current()}</th>
									<th class="py-1 font-medium">{m.workflow_schedule_review_proposed()}</th>
								</tr>
							</thead>
							<tbody>
								<tr class="border-b border-border">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_schedule_cadence()}</th>
									<td class="py-1 pr-2">{review.cadenceText(review.stored.schedule)}</td>
									<td class="py-1">{review.cadenceText(review.stored.schedule)}</td>
								</tr>
								<tr class="border-b border-border">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_schedule_review_next_slot()}</th>
									<td class="py-1 pr-2">{formatScheduledInstant(review.stored.nextRunAt)}</td>
									<td class="py-1">{formatScheduledInstant(review.stored.nextRunAt)}</td>
								</tr>
								{#if review.lockedEndAt}
									<tr class="border-b border-border">
										<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_schedule_review_end()}</th>
										<td class="py-1 pr-2">{formatScheduledDate(review.lockedEndAt)}</td>
										<td class="py-1">{formatScheduledDate(review.lockedEndAt)}</td>
									</tr>
								{/if}
								<tr class="border-b border-border">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_trigger_max_firings()}</th>
									<td class="py-1 pr-2">{review.stored.maxFirings}</td>
									<td class="py-1">{review.stored.maxFirings}</td>
								</tr>
							</tbody>
						</table>
					</div>
				</section>
				<section class="min-w-0 space-y-2" aria-label={m.workflow_schedule_review_source()}>
					<h3 class="font-medium">{m.workflow_schedule_review_source()}</h3>
					<p class="text-muted-foreground">{m.workflow_schedule_review_source_note()}</p>
					{#if review.originalBundleLoading}
						<p role="status">{m.workflow_loading()}</p>
					{:else if review.originalBundleError}
						<p role="alert" class="text-destructive">{m.workflow_schedule_review_source_unavailable()}</p>
						<button type="button" class="workflow-button" onclick={() => review.loadOriginalBundle()}>
							{m.workflow_schedule_review_retry_source()}
						</button>
					{:else if review.originalBundle}
						<WorkflowBundleDiff previous={review.originalBundle} current={review.reviewed.bundle} />
					{/if}
				</section>
				<section class="min-w-0 space-y-2" aria-label={m.workflow_schedule_review_inputs()}>
					<h3 class="font-medium">{m.workflow_schedule_review_inputs()}</h3>
					<WorkflowLaunchInputs executorId={review.target.executorId}
						schema={review.schema}
						values={review.inputs}
						disabled={review.formDisabled}
						invalidField={!review.converted.ok && review.inputs[review.converted.field] !== undefined ? review.converted.field : undefined}
						onchange={(name, value) => review.changeInput(name, value)}
					/>
					{#each Object.keys(review.schema) as field (field)}
						{@const oldValue = displayWorkflowInputValue(review.stored.inputs[field])}
						<p class="break-all text-muted-foreground">
							<span class="font-medium">{field}</span> ·
							<span>{oldValue === null ? m.workflow_schedule_review_new_input() : m.workflow_schedule_review_previous_value({ value: oldValue })}</span>
						</p>
					{/each}
					{#each review.removedInputs as field (field)}
						<p class="text-muted-foreground" data-workflow-schedule-removed-input={field}>
							{m.workflow_schedule_review_removed_input({ field })}
						</p>
					{/each}
				</section>
				<section class="min-w-0 space-y-2" aria-label={m.workflow_schedule_review_target()}>
					<h3 class="font-medium">{m.workflow_schedule_review_target()}</h3>
					<WorkflowTargetFields target={review.target} maxLaunches={review.maxLaunches} disabled={review.formDisabled}
						ontarget={(value) => review.changeTarget(value)}
						onbudget={(value) => review.changeBudget(value)} />
					<p class="text-muted-foreground">{m.workflow_schedule_review_target_note()}</p>
					<div class="overflow-auto">
						<table class="w-full border-collapse text-left" data-workflow-schedule-target-comparison>
							<caption class="sr-only">{m.workflow_schedule_review_target()}</caption>
							<thead>
								<tr class="border-b border-border text-muted-foreground">
									<th class="py-1 pr-2 font-medium"></th>
									<th class="py-1 pr-2 font-medium">{m.workflow_schedule_review_current()}</th>
									<th class="py-1 font-medium">{m.workflow_schedule_review_proposed()}</th>
								</tr>
							</thead>
							<tbody>
								<tr class="border-b border-border" data-workflow-schedule-target-row="executor">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_launch_executor()}</th>
									<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{review.stored.target.executorId}</td>
									<td class="py-1 break-all" data-workflow-schedule-target-proposed>{review.proposedTarget.executorId}</td>
								</tr>
								<tr class="border-b border-border" data-workflow-schedule-target-row="folder">
									<th scope="row" class="py-1 pr-2 font-medium">{m.chat_new_chat_project_path()}</th>
									<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{review.stored.target.projectPath}</td>
									<td class="py-1 break-all" data-workflow-schedule-target-proposed>{review.proposedTarget.projectPath}</td>
								</tr>
								<tr class="border-b border-border" data-workflow-schedule-target-row="agent">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_launch_agent()}</th>
									<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{review.stored.target.agentId}</td>
									<td class="py-1 break-all" data-workflow-schedule-target-proposed>{review.proposedTarget.agentId}</td>
								</tr>
								{#if review.stored.target.modelSpec || review.proposedTarget.modelSpec}
									<tr class="border-b border-border align-top" data-workflow-schedule-target-row="model">
										<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_default_model()}</th>
										<td class="py-1 pr-2 break-all" data-workflow-schedule-target-current>{@render modelRoute(review.stored.target.modelSpec)}</td>
										<td class="py-1 break-all" data-workflow-schedule-target-proposed>{@render modelRoute(review.proposedTarget.modelSpec)}</td>
									</tr>
								{/if}
								<tr class="border-b border-border" data-workflow-schedule-target-row="budget">
									<th scope="row" class="py-1 pr-2 font-medium">{m.workflow_launch_budget()}</th>
									<td class="py-1 pr-2" data-workflow-schedule-target-current>{review.stored.budget.maxLaunches}</td>
									<td class="py-1" data-workflow-schedule-target-proposed>{review.proposedMaxLaunches ?? ''}</td>
								</tr>
							</tbody>
						</table>
					</div>
				</section>
				{#if review.inputSize > MAX_WORKFLOW_SCHEDULE_INPUT_BYTES}
					<p role="status">{m.workflow_schedule_inputs_too_large({ bytes: MAX_WORKFLOW_SCHEDULE_INPUT_BYTES })}</p>
				{/if}
				{#if review.previewResult && review.proposal && !review.previewDrifted}
					{@const schedule = review.proposal.config.schedule}
					{@const first = schedule.type === 'once' ? schedule.runAtUtc : schedule.firstRunAtUtc}
					<p>{m.workflow_schedule_review_slots({ first: formatScheduledInstant(first), count: review.proposal.config.maxFirings })}</p>
					<WorkflowPreviewSummary preview={review.previewResult.preview} />
					<label class="flex items-start gap-2">
						<input type="checkbox" checked={review.previewConfirmed} disabled={review.formDisabled}
							onchange={(event) => review.confirmPreview(event.currentTarget.checked)} />
						<span>{m.workflow_schedule_review_confirm()}</span>
					</label>
				{/if}
				<section class="min-w-0 space-y-1" aria-label={m.workflow_schedule_review_history()}>
					<h3 class="font-medium">{m.workflow_schedule_review_history()}</h3>
					<p class="text-muted-foreground">{m.workflow_schedule_review_in_flight()}</p>
					{#if review.history.length === 0}
						<p class="text-muted-foreground">{m.workflow_schedule_review_history_empty()}</p>
					{:else}
						<ol class="max-h-40 space-y-1 overflow-auto rounded border border-border p-2">
							{#each review.history as entry, index (`${entry.at}:${index}`)}
								<li>
									<span>{formatScheduledInstant(entry.at)}</span>
									<span> · {scheduledRunOutcomeLabel(entry.outcome)}</span>
									{#if entry.message && (entry.outcome === 'failed' || entry.outcome === 'missed')}
										<span class="block text-muted-foreground">{entry.message}</span>
									{/if}
								</li>
							{/each}
						</ol>
					{/if}
				</section>
			{/if}
			{#if review.previewError || review.saveError}
				<p role="alert" class="text-destructive" data-workflow-schedule-error>{review.saveError ?? review.previewError}</p>
			{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={review.savePending} onclick={onclose}>{m.workflow_cancel()}</button>
			{#if review.saveUnknown}
				<button type="button" class="workflow-button" onclick={() => onviewschedules(scheduleId)}>{m.workflow_view_schedules()}</button>
				<button type="button" class="workflow-button" disabled={review.savePending} data-workflow-schedule-reconcile
					onclick={() => void review.reconcileUnknown()}>{m.workflow_schedule_review_reconcile()}</button>
			{/if}
			<button type="button" class="workflow-button" disabled={!review.canPreview}
				data-workflow-schedule-preview onclick={() => void review.previewCurrent()}>{m.workflow_schedule_review_preview()}</button>
			<button type="button" class="workflow-button workflow-button-primary" disabled={!review.canSave}
				data-workflow-schedule-save onclick={() => void review.save()}>{m.workflow_schedule_review_update()}</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
