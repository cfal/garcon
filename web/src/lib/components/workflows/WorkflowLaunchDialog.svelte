<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		type WorkflowLaunchSource,
		type WorkflowRun,
		type WorkflowSchema,
		type WorkflowTarget,
	} from '$shared/workflow-types';
	import { convertFields } from '$lib/workflows/fields/workflow-field-values.js';
	import { previewWorkflow, startWorkflow } from '$lib/api/workflows.js';
	import { getExecutors, getModelCatalog, getWorkspaceContext } from '$lib/context';
	import {
		WorkflowLaunchState,
		type WorkflowStartReceipt,
	} from '$lib/workflows/launch/workflow-launch.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowPreviewApproval from './WorkflowPreviewApproval.svelte';
	import WorkflowTargetFields from './WorkflowTargetFields.svelte';

	let {
		title,
		source,
		inputSchema,
		initialAgentId,
		lastSimulationDigest = null,
		earlier = false,
		receipt,
		onstarted,
		onclose,
	}: {
		title: string;
		source: () => WorkflowLaunchSource;
		inputSchema: WorkflowSchema;
		initialAgentId?: string;
		lastSimulationDigest?: string | null;
		earlier?: boolean;
		receipt: WorkflowStartReceipt;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const executors = getExecutors();
	const modelCatalog = getModelCatalog();
	const workspaceContext = getWorkspaceContext();
	const initial = workspaceContext.current;
	const executorId = initial?.executorId ?? 'local';
	let inputValues = $state<Record<string, string>>({});
	const inputsResult = $derived(convertFields(inputSchema, inputValues));
	function agentAvailable({ executorId, agentId }: WorkflowTarget): boolean {
		return modelCatalog.forExecutor(executorId).getSelectableAgents().includes(agentId);
	}

	const launch = new WorkflowLaunchState(
		{
			executorId,
			projectPath: initial?.projectPath ?? '',
			agentId: untrack(() => initialAgentId) ?? modelCatalog.forExecutor(executorId).getSelectableAgents()[0] ?? '',
		},
		{
			preview: previewWorkflow,
			start: startWorkflow,
			source: () => source(),
			targetAvailable: (target) => executors.isReady(target.executorId) && agentAvailable(target),
			inputs: () => inputsResult.ok ? inputsResult.value : null,
			receipt: untrack(() => receipt),
		},
	);
	const preview = $derived(launch.previewCurrent ? launch.preview?.response ?? null : null);
	const noLivePreview = $derived(preview !== null && !preview.previewDigest.trim());
	const launchContext = $derived(earlier ? 'earlier' : 'saved');
	const showExecutor = $derived(executors.executors.length !== 1 || executors.executors[0]?.id !== launch.executorId);
	const executorLabel = $derived(executors.executors.find((entry) => entry.id === launch.executorId)?.label ?? launch.executorId);
	let advanced = $state(!agentAvailable(launch.target) || launch.maxLaunches !== undefined);

	const previewRequest = $derived(launch.previewRequest);
	$effect(() => {
		const request = previewRequest;
		if (!request) return;
		const timer = setTimeout(() => {
			if (!launch.starting && !launch.previewing && !launch.previewCurrent) void launch.runPreview();
		}, 400);
		return () => {
			clearTimeout(timer);
			launch.cancel();
		};
	});

	async function start(): Promise<void> {
		const run = await launch.start();
		if (run) onstarted(run);
	}

	function setTarget(target: WorkflowTarget): void {
		if (launch.starting) return;
		if (target.executorId !== launch.executorId) {
			const agents = modelCatalog.forExecutor(target.executorId).getSelectableAgents();
			launch.switchExecutor(target.executorId, agents);
			if (!launch.agentId || !agents.includes(launch.agentId)) advanced = true;
			return;
		}
		launch.projectPath = target.projectPath;
		launch.agentId = target.agentId;
	}
</script>

{#snippet targetFields(layout: 'location' | 'options')}
	<WorkflowTargetFields
		target={launch.target}
		maxLaunches={launch.maxLaunches}
		{layout}
		{showExecutor}
		disabled={launch.starting}
		ontarget={setTarget}
		onbudget={(value) => (launch.maxLaunches = value)}
	/>
{/snippet}

<Dialog.Root
	open
	requestClose={() => {
		if (!launch.starting) {
			launch.cancel();
			onclose();
		}
	}}
>
	<Dialog.Content class="max-h-[90dvh] overflow-auto sm:max-w-[42.5rem]">
		<Dialog.Header>
			<Dialog.Title>{title}</Dialog.Title>
			<Dialog.Description class="[overflow-wrap:anywhere]" data-workflow-launch-context={launchContext}>{m.workflow_launch_revision({ revision: source().published.revision })}{showExecutor ? '' : ` · ${executorLabel}`}
				{#if earlier}<span class="block">{m.workflow_saved_launch_earlier_description()}</span>{/if}
			</Dialog.Description>
		</Dialog.Header>
		<div class="min-w-0 space-y-3 text-sm" data-workflow-launch>
			{@render targetFields('location')}
			{#if !executors.isReady(launch.executorId)}
				<p role="status">{m.executors_named_unavailable({ label: executorLabel })}</p>
			{:else if launch.agentId && !agentAvailable(launch.target)}
				<p role="status">{m.workflow_launch_advanced()} · {m.workflow_trigger_agent_choose()}</p>
			{/if}
			{#if Object.keys(inputSchema).length > 0}
				<fieldset disabled={launch.starting} class="min-w-0 space-y-2" data-workflow-launch-inputs>
					<legend class="sr-only">{m.workflow_scenario_inputs()}</legend>
					{#each Object.entries(inputSchema) as [name, type] (name)}
						<label class="grid min-w-0 items-center gap-1 sm:grid-cols-[9rem_minmax(0,1fr)]">
							<span class="break-words text-muted-foreground">{m.workflow_fixture_field({ name, type })}</span>
							{#if type === 'boolean'}
								<select class="workflow-input text-base" value={inputValues[name] ?? ''}
									onchange={(event) => (inputValues = { ...inputValues, [name]: event.currentTarget.value })}>
									<option value="" disabled>—</option>
									{#each [true, false] as choice (choice)}
										<option value={String(choice)}>{String(choice)}</option>
									{/each}
								</select>
							{:else if type === 'json'}
								<textarea class="workflow-input min-h-24 w-full font-mono text-base"
									value={inputValues[name] ?? ''}
									oninput={(event) => (inputValues = { ...inputValues, [name]: event.currentTarget.value })}></textarea>
							{:else}
								<input class="workflow-input min-w-0 text-base"
									inputmode={type === 'number' ? 'decimal' : 'text'}
									value={inputValues[name] ?? ''}
									oninput={(event) => (inputValues = { ...inputValues, [name]: event.currentTarget.value })} />
							{/if}
						</label>
					{/each}
				</fieldset>
			{/if}
			{#if !inputsResult.ok && inputValues[inputsResult.field] !== undefined}
				<p role="alert" class="text-destructive" data-workflow-launch-input-invalid={inputsResult.field}>
					{m.workflow_launch_inputs_invalid({ field: inputsResult.field })}
				</p>
			{/if}
			{#if preview}
				<WorkflowPreviewApproval
					{preview}
					{lastSimulationDigest}
					{noLivePreview}
					previewCurrent={launch.previewCurrent}
				/>
			{/if}
			<details bind:open={advanced} class="space-y-2 border-t border-border pt-2 text-xs">
				<summary class="cursor-pointer font-medium">{m.workflow_launch_advanced()}</summary>
				{@render targetFields('options')}
				<button
					type="button"
					class="workflow-button"
					disabled={launch.starting || launch.previewing || !launch.targetComplete || !launch.budgetValid || !inputsResult.ok}
					onclick={() => void launch.runPreview()}
					data-workflow-preview
				>
					{launch.previewing ? m.workflow_launch_previewing() : m.workflow_launch_preview()}
				</button>
			</details>
			{#if launch.outcomeUnknown}
				{@const detail = launch.error ?? m.workflow_launch_previous_attempt()}
				<p
					role="alert"
					class="text-muted-foreground"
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
		<Dialog.Footer class="[&>button]:justify-center">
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
				{:else if preview?.requiresBypassConfirmation}
					{launch.recovery === 'retry' ? m.workflow_retry_bypass() : m.workflow_run_bypass()}
				{:else if launch.recovery === 'retry'}
					{m.workflow_launch_retry()}
				{:else if earlier}
					{m.workflow_saved_launch_earlier_start()}
				{:else}
					{m.workflow_launch_start()}
				{/if}
			</button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
