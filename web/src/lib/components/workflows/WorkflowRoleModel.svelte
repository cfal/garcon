<script lang="ts">
	import WorkflowLaunchExecutor from './WorkflowLaunchExecutor.svelte';
	import { untrack } from 'svelte';
	import type { WorkflowModelSpec } from '$shared/workflow-types';
	import { getExecutors, getModelCatalog } from '$lib/context';
	import ModelSelectorPopover from '$lib/components/model-selector/ModelSelectorPopover.svelte';
	import type { ModelSelectorChange } from '$lib/components/model-selector/model-selector-types';
	import { roleModelAvailable, roleModelSelection } from './workflow-role-model.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		name,
		executorId,
		value,
		disabled = false,
		clearable,
		onexecutor,
		onchange,
	}: {
		name: string;
		executorId: string;
		value?: WorkflowModelSpec;
		disabled?: boolean;
		clearable: boolean;
		onexecutor: (id: string) => void;
		onchange: (value: WorkflowModelSpec | undefined) => void;
	} = $props();

	const executors = getExecutors();
	const root = getModelCatalog();
	const catalog = $derived(root.forExecutor(executorId));
	const ready = $derived(executors.isReady(executorId));
	const agents = $derived(catalog.getSelectableAgents().filter((id) => id !== 'shell'));

	$effect(() => {
		if (!ready) return;
		const models = catalog;
		void models.version;
		untrack(() => void models.refreshIfStale());
	});

	const invalid = $derived(value && !roleModelAvailable(catalog, agents, value));
	const currentAgent = $derived(value && !invalid ? value.agentId : (agents[0] ?? ''));

	function select(next: ModelSelectorChange) {
		if (disabled || !ready) return;
		const selection = roleModelSelection(next, executorId, catalog);
		if (selection && roleModelAvailable(catalog, agents, selection)) onchange(selection);
	}
</script>

<fieldset class="min-w-0 space-y-1.5" data-workflow-model-input={name}>
	<legend class="break-all text-sm font-medium">{name}</legend>
	<WorkflowLaunchExecutor {executorId} {disabled} onchange={onexecutor} />
	<div class="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
		{#key executors.pathContextKey(executorId)}
			<ModelSelectorPopover
				value={value && !invalid
					? { ...value, executorId, thinkingMode: value.thinkingMode ?? undefined }
					: { executorId, agentId: currentAgent, model: '', emptyModel: 'unset' }}
				triggerLabel={!value
					? m.workflow_role_model_choose()
					: invalid
						? `${value.agentId} / ${value.model}`
						: undefined}
				mode={{
					executor: 'fixed',
					agent: 'select',
					source: 'select',
					effort: 'select',
					surface: 'settings',
				}}
				getSelectableAgentIds={() => agents}
				disabled={disabled || !ready || !agents.length}
				onChange={select}
				align="start"
			/>
		{/key}
		{#if clearable}
			<button
				type="button"
				class="min-h-10 rounded px-1 text-xs underline-offset-2 hover:underline focus-visible:ring-2 focus-visible:ring-ring"
				{disabled}
				onclick={() => onchange(undefined)}>{m.common_clear()}</button
			>
		{/if}
	</div>
	{#if value?.apiProviderId}
		<details class="text-xs text-muted-foreground">
			<summary class="cursor-pointer">{m.workflow_defaults_route()}</summary>
			<p class="break-all">{value.apiProviderId}</p>
			{#if value.modelEndpointId}<p class="break-all">{value.modelEndpointId}</p>{/if}
		</details>
	{/if}
	{#if !ready || invalid || !agents.length}
		<p role="status" class="text-xs text-muted-foreground">
			{ready ? m.workflow_role_model_invalid() : m.workflow_role_model_offline()}
		</p>
	{/if}
</fieldset>
