<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowTarget } from '$shared/workflow-types';
	import { MAX_WORKFLOW_SCHEDULE_FIRINGS, MAX_WORKFLOW_SCHEDULE_INPUT_BYTES, SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX, normalizeScheduledPromptName, type WorkflowScheduleConfig } from '$shared/scheduled-prompts';
	import { createWorkflowSchedule, previewWorkflowSchedule } from '$lib/api/workflow-schedules.js';
	import { getScheduledPrompts, getWorkspaceContext } from '$lib/context';
	import { browserTimeZoneLabel } from '$lib/scheduling/local-schedule';
	import { convertFields } from '$lib/workflows/fields/workflow-field-values.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import { isDefiniteWorkflowRejection } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import { workflowScheduleCadence } from '$lib/workflows/triggers/workflow-schedule-cadence.js';
	import { WorkflowTriggerPreviewState } from '$lib/workflows/triggers/workflow-trigger-preview.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { triggerErrorText } from './workflow-labels.js';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';
	import WorkflowTargetFields from './WorkflowTargetFields.svelte';

	let { prepared, onclose, onviewschedules }: {
		prepared: WorkflowPreparedRevision;
		onclose: () => void;
		onviewschedules: (scheduleId?: string) => void;
	} = $props();
	const defaultTarget = getWorkspaceContext().current;
	const schedules = getScheduledPrompts();
	let target = $state<WorkflowTarget>({ executorId: defaultTarget?.executorId ?? 'local', projectPath: defaultTarget?.projectPath ?? '', agentId: '' });
	const timezone = browserTimeZoneLabel();
	const encoder = new TextEncoder();
	let inputs = $state<Record<string, string>>({});
	let name = $state(untrack(() => prepared.revision.name));
	let scheduleType = $state<'once' | 'recurring'>('once');
	let firstDate = $state('');
	let firstTime = $state('');
	let intervalMinutes = $state<number | undefined>(1440);
	let maxFirings = $state<number | undefined>(1);
	let maxLaunches = $state<number | undefined>(1);
	let savePending = $state(false);
	let saveUnknown = $state(false);
	let saveError = $state<string | null>(null);
	const preview = new WorkflowTriggerPreviewState(previewWorkflowSchedule);
	const fields = $derived(Object.entries(prepared.program?.inputs ?? {}));
	const converted = $derived(convertFields(prepared.program?.inputs ?? {}, inputs));
	const inputSize = $derived(converted.ok ? encoder.encode(JSON.stringify(converted.value)).length : 0);
	const config = $derived(buildConfig());
	const approval = $derived(preview.approval(config));
	let disposed = false;
	onDestroy(() => { disposed = true; preview.invalidate(); });

	function buildConfig(): WorkflowScheduleConfig | null {
		const cadence = workflowScheduleCadence({ type: scheduleType, firstDate, firstTime, intervalMinutes, maxFirings }, Date.now());
		const title = normalizeScheduledPromptName(name);
		if (!prepared.program || !cadence.ok || !converted.ok || title === null || !target.agentId || !target.projectPath.trim() ||
			maxLaunches === undefined || !Number.isSafeInteger(maxLaunches) || maxLaunches < 1 ||
			inputSize > MAX_WORKFLOW_SCHEDULE_INPUT_BYTES) return null;
		return {
			definitionId: prepared.revision.definitionId, revision: prepared.revision.revision,
			schedule: cadence.schedule, maxFirings: cadence.maxFirings,
			target: { ...target, projectPath: target.projectPath.trim() }, inputs: converted.value,
			budget: { maxLaunches }, ...(title === undefined ? {} : { name: title }),
		};
	}

	async function save(): Promise<void> {
		const captured = buildConfig();
		const accepted = preview.approval(captured);
		if (!captured || !accepted || savePending || saveUnknown) return;
		savePending = true;
		saveError = null;
		let dispatched = false;
		try {
			const { revision } = await schedules.refresh();
			if (disposed || preview.approval(buildConfig()) !== accepted) return;
			const apply = schedules.captureMutation();
			dispatched = true;
			const result = await createWorkflowSchedule({ config: captured, configDigest: accepted.configDigest, expectedRevision: revision });
			if (!disposed) {
				apply(result.snapshot);
				onviewschedules(result.scheduledPrompt.id);
			}
		} catch (error) {
			saveUnknown = dispatched && !isDefiniteWorkflowRejection(error);
			saveError = saveUnknown ? m.workflow_schedule_outcome_unknown() : triggerErrorText(error);
			preview.invalidate();
		} finally {
			savePending = false;
		}
	}

	function previewCurrent(): void {
		const current = buildConfig();
		if (!current || savePending || saveUnknown) return;
		saveError = null;
		void preview.preview(current);
	}
</script>

<Dialog.Root open requestClose={() => { if (!savePending) onclose(); }}>
	<Dialog.Content class="max-h-[90dvh] overflow-auto sm:max-w-3xl" data-workflow-schedule-dialog>
		<Dialog.Header>
			<Dialog.Title>{m.workflow_schedule_title({ name: prepared.revision.name, revision: prepared.revision.revision })}</Dialog.Title>
			<Dialog.Description>{m.workflow_schedule_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="grid min-w-0 gap-3 text-xs">
			<WorkflowTargetFields {target} {maxLaunches} disabled={savePending || saveUnknown}
				ontarget={(value) => { target = value; preview.invalidate(); }} onbudget={(value) => { maxLaunches = value; preview.invalidate(); }} />
			<fieldset disabled={savePending || saveUnknown} class="grid min-w-0 gap-2 sm:grid-cols-2" oninput={() => preview.invalidate()} onchange={() => preview.invalidate()}>
				<label class="block"><span>{m.workflow_publish_name()}</span><input class="workflow-input text-base mt-1 w-full" bind:value={name} /></label>
				<label class="block"><span>{m.workflow_schedule_cadence()}</span><select class="workflow-input text-base mt-1 w-full" value={scheduleType}
					onchange={(event) => { scheduleType = event.currentTarget.value === 'recurring' ? 'recurring' : 'once'; }}>
					<option value="once">{m.workflow_schedule_once()}</option><option value="recurring">{m.workflow_schedule_recurring()}</option>
				</select></label>
				<label class="block"><span>{m.workflow_schedule_date()}</span><input class="workflow-input text-base mt-1 w-full" type="date" bind:value={firstDate} /></label>
				<label class="block"><span>{m.workflow_schedule_time({ timezone })}</span><input class="workflow-input text-base mt-1 w-full" type="time" bind:value={firstTime} /></label>
				{#if scheduleType === 'recurring'}
					<label class="block"><span>{m.workflow_schedule_interval()}</span><input class="workflow-input text-base mt-1 w-full" type="number" min="1" max={SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX} step="1" bind:value={intervalMinutes} /></label>
					<label class="block"><span>{m.workflow_trigger_max_firings()}</span><input class="workflow-input text-base mt-1 w-full" type="number" min="1" max={MAX_WORKFLOW_SCHEDULE_FIRINGS} step="1" bind:value={maxFirings} /></label>
				{/if}
				{#each fields as [field, type] (field)}
					<label class="block"><span>{m.workflow_fixture_field({ name: field, type })}</span><input class="workflow-input text-base mt-1 w-full" bind:value={inputs[field]} /></label>
				{/each}
			</fieldset>
			{#if !converted.ok}<p role="status">{m.workflow_launch_inputs_invalid({ field: converted.field })}</p>
			{:else if inputSize > MAX_WORKFLOW_SCHEDULE_INPUT_BYTES}<p role="status">{m.workflow_schedule_inputs_too_large({ bytes: MAX_WORKFLOW_SCHEDULE_INPUT_BYTES })}</p>{/if}
			{#if preview.result && config}
				{@const first = config.schedule.type === 'once' ? config.schedule.runAtUtc : config.schedule.firstRunAtUtc}
				<p>{m.workflow_schedule_approved_slots({ first, count: config.maxFirings })}</p>
				<WorkflowPreviewSummary preview={preview.result.preview} />
				<label class="flex items-start gap-2"><input type="checkbox" checked={preview.confirmed} disabled={savePending || saveUnknown}
					onchange={(event) => preview.confirm(event.currentTarget.checked)} />{m.workflow_schedule_confirm()}</label>
			{/if}
			{#if preview.error || saveError}<p role="alert" class="text-destructive">{saveError ?? preview.error}</p>{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={savePending} onclick={onclose}>{m.workflow_cancel()}</button>
			{#if saveUnknown}<button type="button" class="workflow-button" onclick={() => onviewschedules()}>{m.workflow_view_schedules()}</button>{/if}
			<button type="button" class="workflow-button" disabled={!config || preview.loading || savePending || saveUnknown}
				data-workflow-schedule-preview onclick={previewCurrent}>{m.workflow_launch_preview()}</button>
			<button type="button" class="workflow-button workflow-button-primary" disabled={!approval || savePending || saveUnknown}
				data-workflow-schedule-save onclick={() => void save()}>{m.workflow_schedule_enable()}</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
