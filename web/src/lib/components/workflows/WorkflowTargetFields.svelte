<script lang="ts">
	import WorkflowProjectPath from './WorkflowProjectPath.svelte';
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
		showExecutor = true,
		showAgent = true,
		ontarget,
		onbudget,
	}: {
		target: WorkflowTarget;
		maxLaunches: number | undefined;
		disabled?: boolean;
		fixedCheckout?: boolean;
		layout?: 'trigger' | 'location' | 'options';
		showExecutor?: boolean;
		showAgent?: boolean;
		ontarget: (target: WorkflowTarget) => void;
		onbudget: (value: WorkflowBudget['maxLaunches'] | undefined) => void;
	} = $props();
	const executors = getExecutors();
	const catalog = getModelCatalog();
	const fieldId = $props.id();
	const targetCatalog = $derived(catalog.forExecutor(target.executorId));
	const agents = $derived(targetCatalog.getSelectableAgents());
	const launchLayout = $derived(layout !== 'trigger');

	$effect(() => {
		if (layout === 'location' || !executors.isReady(target.executorId)) return;
		const selectedCatalog = targetCatalog;
		void selectedCatalog.version;
		untrack(() => void selectedCatalog.refreshIfStale());
	});

	function selectAgent(agentId: string): void {
		if (agentId === target.agentId) return;
		ontarget({ executorId: target.executorId, projectPath: target.projectPath, agentId });
	}

	function selectExecutor(executorId: string): void {
		if (executorId === target.executorId) return;
		ontarget({ executorId, projectPath: '', agentId: '' });
	}
</script>

{#snippet agentField()}
	<div class="min-w-0">
		<label for={`${fieldId}-agent`} class:text-muted-foreground={launchLayout}>
			{m.workflow_launch_agent()}
		</label>
		<select
			id={`${fieldId}-agent`}
			data-workflow-launch-agent={launchLayout || undefined}
			class="workflow-input text-base mt-1 block w-full"
			value={target.agentId}
			onchange={(event) => selectAgent(event.currentTarget.value)}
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

<fieldset
	{disabled}
	class={['grid min-w-0 gap-2', layout === 'location' && showExecutor ? 'sm:grid-cols-3' : 'sm:grid-cols-2']}
>
	{#if layout !== 'options' && showExecutor}
		<div class="min-w-0">
			<label for={`${fieldId}-executor`} class:text-muted-foreground={launchLayout}>
				{m.workflow_launch_executor()}
			</label>
			<select
				id={`${fieldId}-executor`}
				data-workflow-launch-executor={launchLayout || undefined}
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
	{/if}
	{#if layout !== 'location' && showAgent}
		{@render agentField()}
	{/if}
	{#if layout !== 'options'}
		<div class="min-w-0 space-y-1 sm:col-span-2">
			<label for={fieldId + '-path'} class:text-muted-foreground={launchLayout}>{m.chat_new_chat_project_path()}</label>
			{#if fixedCheckout}
				<input id={fieldId + '-path'} class="workflow-input block w-full text-base" value={target.projectPath} readonly />
			{:else}
				{#key executors.pathContextKey(target.executorId)}
					<WorkflowProjectPath id={fieldId + '-path'} {target} {disabled} {launchLayout} {ontarget} />
				{/key}
			{/if}
		</div>
	{/if}
	{#if layout !== 'location'}
		<label class="block min-w-0">
			<span class:text-muted-foreground={launchLayout}>{m.workflow_launch_budget()}</span>
			<input
				class="workflow-input text-base mt-1 block w-full"
				type="number"
				min="1"
				step="1"
				placeholder={m.workflow_unlimited()}
				value={maxLaunches ?? ''}
				oninput={(event) => {
					const value = event.currentTarget.valueAsNumber;
					onbudget(event.currentTarget.validity.badInput ? NaN : Number.isNaN(value) ? undefined : value);
				}}
			/>
		</label>
	{/if}
</fieldset>
