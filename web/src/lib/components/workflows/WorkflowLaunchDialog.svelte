<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		WORKFLOW_SEMANTICS_V2,
		type WorkflowLaunchSource,
		type WorkflowRun,
		type WorkflowSchema,
		type WorkflowTarget,
	} from '$shared/workflow-types';
	import {
		convertFields,
		type WorkflowFieldsResult,
	} from '$lib/workflows/fields/workflow-field-values.js';
	import { previewWorkflow, startWorkflow } from '$lib/api/workflows.js';
	import { getExecutors, getModelCatalog, getWorkspaceContext } from '$lib/context';
	import {
		WorkflowLaunchState,
		type WorkflowStartReceipt,
	} from '$lib/workflows/launch/workflow-launch.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';

	let {
		title,
		source,
		inputs,
		inputSchema,
		initialTarget,
		initialBudget,
		lastSimulationDigest = null,
		receipt,
		onstarted,
		onclose,
	}: {
		title: string;
		source: () => WorkflowLaunchSource;
		inputs?: () => WorkflowFieldsResult;
		inputSchema?: WorkflowSchema;
		initialTarget?: WorkflowTarget;
		initialBudget?: number;
		lastSimulationDigest?: string | null;
		receipt: WorkflowStartReceipt;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const executors = getExecutors();
	const modelCatalog = getModelCatalog();
	const workspaceContext = getWorkspaceContext();
	const initial = workspaceContext.current;
	let inputValues = $state<Record<string, string>>({});
	const schemaInputs = $derived(inputSchema ? convertFields(inputSchema, inputValues) : null);
	const currentInputs = (): WorkflowFieldsResult =>
		schemaInputs ?? inputs?.() ?? convertFields({}, {});
	const launch = new WorkflowLaunchState(
		untrack(() => initialTarget) ?? {
			executorId: initial?.executorId ?? 'local',
			projectPath: initial?.projectPath ?? '',
			agentId: modelCatalog.forExecutor(initial?.executorId).getSelectableAgents()[0] ?? '',
		},
		{
			preview: previewWorkflow,
			start: startWorkflow,
			source: () => source(),
			inputs: () => {
				const result = currentInputs();
				return result.ok ? result.value : null;
			},
			receipt: untrack(() => receipt),
		},
		untrack(() => initialBudget),
	);
	const agents = $derived(modelCatalog.forExecutor(launch.executorId).getSelectableAgents());
	const preview = $derived(launch.preview?.response ?? null);
	const noLivePreview = $derived(preview !== null && !preview.previewDigest.trim());
	const inputsResult = $derived(currentInputs());

	async function start(): Promise<void> {
		const run = await launch.start();
		if (run) onstarted(run);
	}

	function changeExecutor(executorId: string): void {
		launch.executorId = executorId;
		const available = modelCatalog.forExecutor(executorId).getSelectableAgents();
		if (!available.includes(launch.agentId as (typeof available)[number])) {
			launch.agentId = available[0] ?? '';
		}
	}
</script>

<Dialog.Root
	open
	requestClose={() => {
		if (!launch.starting) {
			launch.cancel();
			onclose();
		}
	}}
>
	<Dialog.Content class="max-h-[90vh] overflow-auto sm:max-w-3xl">
		<Dialog.Header>
			<Dialog.Title>{title}</Dialog.Title>
			<Dialog.Description>{m.workflow_launch_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="space-y-3 text-xs" data-workflow-launch>
			<div class="grid gap-2 sm:grid-cols-3">
				<label class="block">
					<span class="text-muted-foreground">{m.workflow_launch_executor()}</span>
					<select
						class="workflow-input text-base mt-1 block w-full"
						value={launch.executorId}
						onchange={(event) => changeExecutor(event.currentTarget.value)}
					>
						{#each executors.executors as executor (executor.id)}
							<option value={executor.id}>{executor.label}</option>
						{/each}
					</select>
				</label>
				<label class="block sm:col-span-2">
					<span class="text-muted-foreground">{m.workflow_launch_folder()}</span>
					<input class="workflow-input text-base mt-1 block w-full" bind:value={launch.projectPath} />
				</label>
				<label class="block">
					<span class="text-muted-foreground">{m.workflow_launch_agent()}</span>
					<select class="workflow-input text-base mt-1 block w-full" bind:value={launch.agentId}>
						{#each agents as agent (agent)}
							<option value={agent}>{modelCatalog.forExecutor(launch.executorId).getAgentLabel(agent)}</option>
						{/each}
					</select>
				</label>
				<label class="block">
					<span class="text-muted-foreground">{m.workflow_launch_budget()}</span>
					<input
						class="workflow-input text-base mt-1 block w-full"
						type="number"
						min="1"
						step="1"
						bind:value={launch.maxLaunches}
					/>
				</label>
			</div>
			{#if inputSchema && Object.keys(inputSchema).length > 0}
				<fieldset class="space-y-1" data-workflow-launch-inputs>
					<legend class="font-medium">{m.workflow_scenario_inputs()}</legend>
					{#each Object.entries(inputSchema) as [name, type] (name)}
						<label class="flex items-center gap-2">
							<span class="w-32 shrink-0 truncate text-muted-foreground">{m.workflow_fixture_field({ name, type })}</span>
							<input
								class="workflow-input text-base min-w-0 flex-1"
								value={inputValues[name] ?? ''}
								oninput={(event) => (inputValues = { ...inputValues, [name]: event.currentTarget.value })}
							/>
						</label>
					{/each}
				</fieldset>
			{/if}
			{#if !inputsResult.ok}
				<p role="alert" class="text-destructive" data-workflow-launch-input-invalid={inputsResult.field}>
					{m.workflow_launch_inputs_invalid({ field: inputsResult.field })}
				</p>
			{/if}
			<button
				type="button"
				class="workflow-button"
				disabled={launch.previewing || !launch.targetComplete || !launch.budgetValid || !inputsResult.ok}
				onclick={() => void launch.runPreview()}
				data-workflow-preview
			>
				{launch.previewing ? m.workflow_launch_previewing() : m.workflow_launch_preview()}
			</button>
			{#if preview}
				{#if !launch.previewCurrent}
					<p role="status" class="text-status-warning-foreground">{m.workflow_launch_preview_stale()}</p>
				{/if}
				<WorkflowPreviewSummary {preview} {lastSimulationDigest} />
				{#if noLivePreview && preview.semanticsVersion === WORKFLOW_SEMANTICS_V2}
					<p role="status" class="text-status-warning-foreground">{m.workflow_launch_version_simulation_only()}</p>
				{/if}
				{#if preview.requiresBypassConfirmation}
					<label class="flex items-start gap-2 rounded border border-status-warning-border bg-status-warning p-2">
						<input type="checkbox" bind:checked={launch.confirmBypass} disabled={!launch.previewCurrent} />
						<span>{m.workflow_launch_confirm_bypass({ count: preview.budget.maxLaunches })}</span>
					</label>
				{/if}
			{/if}
			{#if launch.outcomeUnknown}
				{@const detail = launch.error ?? m.workflow_launch_previous_attempt()}
				<p
					role="alert"
					class="text-status-warning-foreground"
					data-workflow-start-uncertain
					data-workflow-start-recovery={launch.recovery}
				>
					{launch.recovery === 'retry'
						? m.workflow_launch_unknown_retry({ detail })
						: m.workflow_launch_unknown_blocked({ detail })}
				</p>
			{:else if launch.error}
				<p role="alert" class="text-destructive">{launch.error}</p>
			{/if}
			{#if launch.refusal === 'unrecorded'}
				<p role="alert" class="text-destructive" data-workflow-start-refused>{m.workflow_launch_unrecorded()}</p>
			{:else if launch.refusal === 'stale'}
				<p role="status" data-workflow-start-changed>{m.workflow_launch_changed()}</p>
			{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={launch.starting} onclick={() => { launch.cancel(); onclose(); }}
				>{m.workflow_cancel()}</button
			>
			{#if launch.outcomeUnknown}
				<button
					type="button"
					class="workflow-button"
					onclick={() => launch.discardUnknownStart()}
					data-workflow-start-discard>{m.workflow_launch_discard_unknown()}</button
				>
			{/if}
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				disabled={!launch.canStart}
				onclick={() => void start()}
				data-workflow-start
			>
				{#if launch.starting}
					{m.workflow_launch_starting()}
				{:else if launch.recovery === 'retry'}
					{m.workflow_launch_retry()}
				{:else}
					{m.workflow_launch_start()}
				{/if}
			</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
