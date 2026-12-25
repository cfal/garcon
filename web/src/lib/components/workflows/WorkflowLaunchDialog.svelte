<script lang="ts">
	import WorkflowSavedSource from './WorkflowSavedSource.svelte';
	import { stableJsonStringify, type JsonObject } from '$shared/json';
	import { onDestroy, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import {
		type WorkflowAction,
		type WorkflowBudget,
		type WorkflowLaunchSource,
		type WorkflowRun,
		type WorkflowRunDefaults,
		type WorkflowSchema,
		type WorkflowTarget,
	} from '$shared/workflow-types';
	import { roleModelAvailable } from './workflow-role-model.js';
	import { launchRoles, launchValues } from './workflow-launch-inputs.js';
	import { convertFields } from '$lib/workflows/fields/workflow-field-values.js';
	import { previewWorkflow, startWorkflow } from '$lib/api/workflows.js';
	import { getExecutors, getModelCatalog, getWorkspaceContext } from '$lib/context';
	import {
		WorkflowLaunchState,
		type WorkflowStartReceipt,
	} from '$lib/workflows/launch/workflow-launch.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowLaunchInputs from './WorkflowLaunchInputs.svelte';
	import WorkflowLaunchModel from './WorkflowLaunchModel.svelte';
	import WorkflowPreviewApproval from './WorkflowPreviewApproval.svelte';
	import WorkflowTargetFields from './WorkflowTargetFields.svelte';

	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';

	let {
		prepared,
		title,
		source,
		inputSchema,
		actions,
		previousInputs,
		previousTarget,
		previousBudget,
		defaults,
		lastSimulationDigest = null,
		earlier = false,
		receipt,
		onstarted,
		onclose,
	}: {
		previousInputs?: JsonObject;
		previousTarget?: WorkflowTarget;
		previousBudget?: WorkflowBudget;
		prepared: WorkflowPreparedRevision;
		title: string;
		source: () => WorkflowLaunchSource;
		inputSchema: WorkflowSchema;
		actions: WorkflowAction[];
		defaults?: WorkflowRunDefaults;
		lastSimulationDigest?: string | null;
		earlier?: boolean;
		receipt: WorkflowStartReceipt;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const executors = getExecutors();
	const modelCatalog = getModelCatalog();
	const workspaceContext = getWorkspaceContext();

	const needsProject = $derived(actions.some(({ settings }) => settings.inheritsProject));
	const needsAgent = $derived(
		actions.some(
			({ kind, settings }) => kind === 'agent' && !settings.dynamicModel && !settings.agentId,
		),
	);
	const modelSteps = $derived(actions.filter(({ settings }) => settings.inheritsModel));
	const savedModelSteps = $derived(
		modelSteps.filter(
			({ settings }) => !settings.agentId || settings.agentId === defaults?.modelSpec?.agentId,
		),
	);
	const inheritedModel = $derived(savedModelSteps.length ? defaults?.modelSpec : undefined);
	let modelPending = $state(false);
	function defaultProject() {
		const initial = workspaceContext.current;
		const workspaceExecutor = initial?.executorId ?? 'local';
		if (!needsProject) return { executorId: workspaceExecutor, projectPath: '' };
		if (defaults?.projectSpec) return defaults.projectSpec;
		if (
			inheritedModel &&
			inheritedModel.executorId !== workspaceExecutor &&
			savedModelSteps.some(({ settings }) => settings.inheritsProject)
		) {
			return { executorId: inheritedModel.executorId, projectPath: '' };
		}
		return { executorId: workspaceExecutor, projectPath: initial?.projectPath ?? '' };
	}

	function initialTarget(): WorkflowTarget {
		if (previousTarget) return previousTarget;
		const { executorId, projectPath } = defaultProject();
		const agentId = needsAgent
			? (modelCatalog.forExecutor(executorId).getSelectableAgents()[0] ?? '')
			: '';
		return { executorId, projectPath, agentId };
	}

	let inputValues = $state(untrack(() => launchValues(inputSchema, defaults, previousInputs)));
	const inputsResult = $derived(convertFields(inputSchema, inputValues));
	function agentAvailable({ executorId, agentId }: WorkflowTarget): boolean {
		return (
			executors.isReady(executorId) &&
			modelCatalog.forExecutor(executorId).getSelectableAgents().includes(agentId)
		);
	}

	function modelAvailable(target: WorkflowTarget): boolean {
		if (modelPending) return false;
		const selection = target.modelSpec ?? inheritedModel;
		if (!modelSteps.length || !selection) return !needsAgent || agentAvailable(target);
		const models = modelCatalog.forExecutor(selection.executorId);
		return (
			executors.isReady(selection.executorId) &&
			roleModelAvailable(models, models.getSelectableAgents(), selection)
		);
	}

	const launch: WorkflowLaunchState = new WorkflowLaunchState(
		untrack(initialTarget),
		{
			preview: previewWorkflow,
			start: startWorkflow,
			source: () => source(),
			targetAvailable: (target) =>
				(!needsProject || (!!target.projectPath.trim() && executors.isReady(target.executorId))) &&
				modelAvailable(target),
			inputs: () => (inputsResult.ok && rolesValid ? inputsResult.value : null),
			receipt: untrack(() => receipt),
		},
		untrack(() => previousBudget?.maxLaunches),
	);
	const showAgent = $derived(needsAgent && !launch.modelSpec && !inheritedModel);

	const roles = $derived(
		launchRoles(inputSchema, actions, launch.executorId, inputValues, executors, modelCatalog),
	);
	const rolesValid = $derived(roles.every((role) => role.valid));
	const preview = $derived(launch.previewCurrent ? (launch.preview?.response ?? null) : null);
	const noLivePreview = $derived(preview !== null && !preview.previewDigest.trim());
	const launchContext = $derived(earlier ? 'earlier' : 'saved');
	const showExecutor = $derived(
		executors.executors.length !== 1 || executors.executors[0]?.id !== launch.executorId,
	);
	const executorLabel = $derived(
		executors.executors.find((entry) => entry.id === launch.executorId)?.label ?? launch.executorId,
	);
	const agentOnly = $derived(!needsProject && showAgent);
	let advanced = $state(
		launch.maxLaunches !== undefined ||
			launch.outcomeUnknown ||
			untrack(() => (!!previousTarget || agentOnly) && !launch.targetComplete),
	);
	const previewFailed = $derived(
		launch.error !== null &&
			launch.preview === null &&
			!launch.previewing &&
			!launch.outcomeUnknown,
	);
	$effect(() => {
		if (previewFailed) advanced = true;
	});
	const catalog = $derived(modelCatalog.forExecutor(launch.executorId));
	$effect(() => {
		if (!showAgent || launch.agentId || launch.starting || launch.outcomeUnknown) return;
		if (!executors.isReady(launch.executorId)) return;
		const first = catalog.getSelectableAgents()[0];
		if (first) launch.agentId = first;
	});

	const previewKey = $derived.by(() => {
		const request = launch.previewRequest;
		return request && stableJsonStringify(request);
	});
	let previewTimer: ReturnType<typeof setTimeout> | undefined;
	$effect(() => {
		if (previewKey === null) {
			launch.preview = null;
			return;
		}
		const timer = setTimeout(() => {
			if (!launch.starting && !launch.previewing && !launch.previewCurrent)
				void launch.runPreview();
		}, 400);
		previewTimer = timer;
		return () => {
			clearTimeout(timer);
			const replacingRefusal = launch.previewing && launch.error !== null;
			launch.cancel();
			if (replacingRefusal) launch.error = null;
		};
	});
	onDestroy(() => launch.dispose());

	function previewImmediately(): void {
		clearTimeout(previewTimer);
		void launch.runPreview();
	}

	async function start(): Promise<void> {
		clearTimeout(previewTimer);
		const run = await launch.start();
		if (run) onstarted(run);
	}

	function setTarget(target: WorkflowTarget): void {
		if (launch.starting) return;
		const switched = target.executorId !== launch.executorId;
		const changed = switched || target.projectPath !== launch.projectPath;
		if (switched) {
			const agents = needsAgent
				? modelCatalog.forExecutor(target.executorId).getSelectableAgents()
				: [];
			launch.switchExecutor(target.executorId, agents);
			if (target.projectPath) launch.projectPath = target.projectPath;
			if (needsAgent && !agents.includes(launch.agentId)) advanced = true;
		} else {
			launch.projectPath = target.projectPath;
			launch.agentId = target.agentId;
		}
		if (changed) {
			const projectPath = launch.projectPath.trim();
			launch.projectSpec = projectPath
				? { kind: 'project', executorId: target.executorId, projectPath }
				: undefined;
		}
	}
</script>

{#snippet targetFields(layout: 'location' | 'options')}
	<WorkflowTargetFields
		target={launch.target}
		maxLaunches={launch.maxLaunches}
		{layout}
		{showExecutor}
		{showAgent}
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
			<Dialog.Description
				class="[overflow-wrap:anywhere]"
				data-workflow-launch-context={launchContext}
				>{m.workflow_launch_revision({ revision: source().published.revision })}{showExecutor
					? ''
					: ` · ${executorLabel}`}
				{#if earlier}<span class="block">{m.workflow_saved_launch_earlier_description()}</span>{/if}
			</Dialog.Description>
		</Dialog.Header>
		<div class="min-w-0 space-y-3 text-sm" data-workflow-launch>
			<WorkflowSavedSource {prepared} />
			{#if Object.keys(inputSchema).length > 0}
				<WorkflowLaunchInputs
					schema={inputSchema}
					executorId={launch.executorId}
					values={inputValues}
					disabled={launch.starting}
					invalidField={!inputsResult.ok && inputValues[inputsResult.field] !== undefined
						? inputsResult.field
						: undefined}
					onchange={(name, value) => (inputValues = { ...inputValues, [name]: value })}
				/>
			{/if}
			{#if preview}
				<WorkflowPreviewApproval
					{preview}
					{lastSimulationDigest}
					{noLivePreview}
					previewCurrent={launch.previewCurrent}
				/>
			{/if}
			{#if (needsProject || showAgent) && !executors.isReady(launch.executorId)}
				<p role="status">{m.executors_named_unavailable({ label: executorLabel })}</p>
			{:else if showAgent && launch.agentId && !agentAvailable(launch.target)}
				<p role="status">{m.chat_new_chat_errors_agent_unavailable()}</p>
			{/if}
			<details bind:open={advanced} class="space-y-2 border-t border-border pt-2 text-xs">
				<summary class="cursor-pointer font-medium">{m.workflow_run_defaults()}</summary>
				{#if needsProject}
					{@render targetFields('location')}
				{/if}
				{#if modelSteps.length}
					<WorkflowLaunchModel
						{launch}
						{inheritedModel}
						ondefaultexecutor={agentOnly
							? (executorId) => setTarget({ executorId, projectPath: '', agentId: '' })
							: undefined}
						onpending={(pending) => (modelPending = pending)}
					/>
				{/if}
				{@render targetFields('options')}
				<button
					type="button"
					class="workflow-button"
					disabled={launch.starting ||
						launch.previewing ||
						!launch.targetComplete ||
						!launch.budgetValid ||
						!inputsResult.ok ||
						!rolesValid}
					onclick={previewImmediately}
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
				<p role="alert" class="text-destructive" data-workflow-start-refused>
					{m.workflow_launch_unrecorded()}
				</p>
			{:else if launch.refusal === 'stale'}
				<p role="status" data-workflow-start-changed>{m.workflow_launch_changed()}</p>
			{/if}
		</div>
		<Dialog.Footer class="[&>button]:justify-center">
			<button
				type="button"
				class="workflow-button"
				disabled={launch.starting}
				onclick={() => {
					launch.cancel();
					onclose();
				}}>{m.workflow_cancel()}</button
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
