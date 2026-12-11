<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { JsonObject, JsonValue } from '$shared/json';
	import type { WorkflowLaunchSource, WorkflowRun, WorkflowSchema } from '$shared/workflow-types';
	import { convertFieldValue } from '$lib/workflows/simulation/workflow-scenario.svelte.js';
	import { previewWorkflow, startWorkflow } from '$lib/api/workflows.js';
	import { getExecutors, getModelCatalog, getWorkspaceContext } from '$lib/context';
	import { WorkflowLaunchState } from '$lib/workflows/launch/workflow-launch.svelte.js';
	import type { WorkflowIntentReceipt } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { operationKindLabel } from './workflow-labels.js';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';

	let {
		title,
		source,
		inputs,
		inputSchema,
		lastSimulationDigest = null,
		receipt,
		onstarted,
		onclose,
	}: {
		title: string;
		source: () => WorkflowLaunchSource;
		inputs?: () => JsonObject | null;
		inputSchema?: WorkflowSchema;
		lastSimulationDigest?: string | null;
		receipt: WorkflowIntentReceipt;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const executors = getExecutors();
	const modelCatalog = getModelCatalog();
	const workspaceContext = getWorkspaceContext();
	const initial = workspaceContext.current;
	let inputValues = $state<Record<string, string>>({});
	const schemaInputs = $derived.by((): JsonObject | null => {
		if (!inputSchema) return null;
		const values: Record<string, JsonValue> = {};
		for (const [name, type] of Object.entries(inputSchema)) {
			const converted = convertFieldValue(type, inputValues[name] ?? '');
			if (!converted.ok) return null;
			values[name] = converted.value;
		}
		return values;
	});
	const currentInputs = (): JsonObject | null => (inputSchema ? schemaInputs : (inputs?.() ?? null));
	const launch = new WorkflowLaunchState(
		{
			executorId: initial?.executorId ?? 'local',
			projectPath: initial?.projectPath ?? '',
			agentId: modelCatalog.forExecutor(initial?.executorId).getSelectableAgents()[0] ?? '',
		},
		{
			preview: previewWorkflow,
			start: startWorkflow,
			source: () => source(),
			inputs: () => currentInputs(),
			receipt: untrack(() => receipt),
		},
	);
	const agents = $derived(modelCatalog.forExecutor(launch.executorId).getSelectableAgents());
	const preview = $derived(launch.preview?.response ?? null);
	const inputsValid = $derived(currentInputs() !== null);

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
	onOpenChange={(open) => {
		if (!open && !launch.starting) {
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
			{#if !inputsValid}
				<p role="alert" class="text-destructive">{m.workflow_launch_inputs_invalid()}</p>
			{/if}
			<button
				type="button"
				class="workflow-button"
				disabled={launch.previewing || !launch.targetComplete || !launch.budgetValid || !inputsValid}
				onclick={() => void launch.runPreview()}
				data-workflow-preview
			>
				{launch.previewing ? m.workflow_launch_previewing() : m.workflow_launch_preview()}
			</button>
			{#if preview}
				{#if !launch.previewCurrent}
					<p role="status" class="text-status-warning-foreground">{m.workflow_launch_preview_stale()}</p>
				{/if}
				<WorkflowPreviewSummary {preview} {lastSimulationDigest} kindLabel={operationKindLabel} />
				{#if preview.requiresBypassConfirmation}
					<label class="flex items-start gap-2 rounded border border-status-warning-border bg-status-warning p-2">
						<input type="checkbox" bind:checked={launch.confirmBypass} disabled={!launch.previewCurrent} />
						<span>{m.workflow_launch_confirm_bypass({ count: preview.budget.maxLaunches })}</span>
					</label>
				{/if}
			{/if}
			{#if launch.outcomeUnknown}
				<p role="alert" class="text-status-warning-foreground" data-workflow-start-uncertain>
					{m.workflow_launch_outcome_unknown({ detail: launch.error ?? m.workflow_launch_previous_attempt() })}
				</p>
			{:else if launch.error}
				<p role="alert" class="text-destructive">{launch.error}</p>
			{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={launch.starting} onclick={onclose}
				>{m.workflow_cancel()}</button
			>
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				disabled={!launch.canStart}
				onclick={() => void start()}
				data-workflow-start
			>
				{launch.starting ? m.workflow_launch_starting() : m.workflow_launch_start()}
			</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
