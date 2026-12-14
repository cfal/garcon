<script lang="ts">
	import { untrack } from 'svelte';
	import { getExecutors, getModelCatalog } from '$lib/context';
	import type { WorkflowBudget, WorkflowTarget } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';

	let {
		target,
		maxLaunches,
		disabled = false,
		fixedCheckout = false,
		layout = 'trigger',
		targetForExecutor,
		ontarget,
		onbudget,
	}: {
		target: WorkflowTarget;
		maxLaunches: number | undefined;
		disabled?: boolean;
		fixedCheckout?: boolean;
		layout?: 'trigger' | 'launch';
		targetForExecutor?: (executorId: string) => WorkflowTarget;
		ontarget: (target: WorkflowTarget) => void;
		onbudget: (value: WorkflowBudget['maxLaunches'] | undefined) => void;
	} = $props();
	const executors = getExecutors();
	const catalog = getModelCatalog();
	const fieldId = $props.id();
	const targetCatalog = $derived(catalog.forExecutor(target.executorId));
	const agents = $derived(targetCatalog.getSelectableAgents());
	const launchLayout = $derived(layout === 'launch');

	$effect(() => {
		if (!executors.isReady(target.executorId)) return;
		const selectedCatalog = targetCatalog;
		void selectedCatalog.version;
		untrack(() => void selectedCatalog.refreshIfStale());
	});

	function selectExecutor(executorId: string): void {
		if (executorId === target.executorId) return;
		ontarget(targetForExecutor?.(executorId) ?? { executorId, projectPath: '', agentId: '' });
	}
</script>

{#snippet agentField()}
	<div class="min-w-0">
		<label for={`${fieldId}-agent`} class:text-muted-foreground={launchLayout}>
			{m.workflow_launch_agent()}
		</label>
		<select
			id={`${fieldId}-agent`}
			class="workflow-input text-base mt-1 block w-full"
			value={target.agentId}
			onchange={(event) => ontarget({ ...target, agentId: event.currentTarget.value })}
		>
			{#if !agents.some((agent) => agent === target.agentId)}
				<option value={target.agentId} disabled
					>{target.agentId || m.workflow_trigger_agent_choose()}</option
				>
			{/if}
			{#each agents as agent (agent)}
				<option value={agent}>{targetCatalog.getAgentLabel(agent)}</option>
			{/each}
		</select>
	</div>
{/snippet}

{#snippet folderField()}
	<label class={['block min-w-0', launchLayout && 'sm:col-span-2']}>
		<span class:text-muted-foreground={launchLayout}>{m.workflow_launch_folder()}</span>
		<input
			class="workflow-input text-base mt-1 block w-full"
			value={target.projectPath}
			readonly={fixedCheckout}
			oninput={(event) => ontarget({ ...target, projectPath: event.currentTarget.value })}
		/>
	</label>
{/snippet}

<fieldset
	{disabled}
	class={['grid min-w-0 gap-2', launchLayout ? 'sm:grid-cols-3' : 'sm:grid-cols-2']}
>
	<div class="min-w-0">
		<label for={`${fieldId}-executor`} class:text-muted-foreground={launchLayout}>
			{m.workflow_launch_executor()}
		</label>
		<select
			id={`${fieldId}-executor`}
			class="workflow-input text-base mt-1 block w-full"
			value={target.executorId}
			disabled={fixedCheckout}
			onchange={(event) => selectExecutor(event.currentTarget.value)}
		>
			{#if !executors.executors.some((executor) => executor.id === target.executorId)}
				<option value={target.executorId} disabled>{target.executorId}</option>
			{/if}
			{#each executors.executors as executor (executor.id)}
				<option value={executor.id}>{executor.label}</option>
			{/each}
		</select>
	</div>
	{#if launchLayout}
		{@render folderField()}
		{@render agentField()}
	{:else}
		{@render agentField()}
		{@render folderField()}
	{/if}
	<label class="block min-w-0">
		<span class:text-muted-foreground={launchLayout}>{m.workflow_launch_budget()}</span>
		<input
			class="workflow-input text-base mt-1 block w-full"
			type="number"
			min="1"
			step="1"
			value={maxLaunches ?? ''}
			oninput={(event) => {
				const value = event.currentTarget.valueAsNumber;
				onbudget(Number.isNaN(value) ? undefined : value);
			}}
		/>
	</label>
</fieldset>
