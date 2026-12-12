<script lang="ts">
	import { getExecutors, getModelCatalog } from '$lib/context';
	import type { WorkflowBudget, WorkflowTarget } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';

	let { target, maxLaunches, disabled, fixedCheckout = false, ontarget, onbudget }: {
		target: WorkflowTarget;
		maxLaunches: number | undefined;
		disabled: boolean;
		fixedCheckout?: boolean;
		ontarget: (target: WorkflowTarget) => void;
		onbudget: (value: WorkflowBudget['maxLaunches'] | undefined) => void;
	} = $props();
	const executors = getExecutors();
	const catalog = getModelCatalog();
	const fieldId = $props.id();
	const agents = $derived(catalog.forExecutor(target.executorId).getSelectableAgents());

	function selectExecutor(executorId: string): void {
		if (executorId === target.executorId) return;
		ontarget({ executorId, projectPath: '', agentId: '' });
	}
</script>

<fieldset {disabled} class="grid min-w-0 gap-2 sm:grid-cols-2">
	<div class="min-w-0">
		<label for={`${fieldId}-executor`}>{m.workflow_launch_executor()}</label>
		<select id={`${fieldId}-executor`} class="workflow-input text-base mt-1 w-full" value={target.executorId} disabled={fixedCheckout} onchange={(event) => selectExecutor(event.currentTarget.value)}>
			{#if !executors.executors.some((executor) => executor.id === target.executorId)}
				<option value={target.executorId} disabled>{target.executorId}</option>
			{/if}
			{#each executors.executors as executor (executor.id)}<option value={executor.id}>{executor.label}</option>{/each}
		</select>
	</div>
	<div class="min-w-0">
		<label for={`${fieldId}-agent`}>{m.workflow_launch_agent()}</label>
		<select id={`${fieldId}-agent`} class="workflow-input text-base mt-1 w-full" value={target.agentId}
			onchange={(event) => ontarget({ ...target, agentId: event.currentTarget.value })}>
			{#if !agents.some((agent) => agent === target.agentId)}
				<option value={target.agentId} disabled>{target.agentId || m.workflow_trigger_agent_choose()}</option>
			{/if}
			{#each agents as agent (agent)}<option value={agent}>{catalog.forExecutor(target.executorId).getAgentLabel(agent)}</option>{/each}
		</select>
	</div>
	<label class="block min-w-0">
		<span>{m.workflow_launch_folder()}</span>
		<input class="workflow-input text-base mt-1 w-full" value={target.projectPath} readonly={fixedCheckout}
			oninput={(event) => ontarget({ ...target, projectPath: event.currentTarget.value })} />
	</label>
	<label class="block min-w-0">
		<span>{m.workflow_launch_budget()}</span>
		<input class="workflow-input text-base mt-1 w-full" type="number" min="1" step="1" value={maxLaunches ?? ''}
			oninput={(event) => onbudget(Number.isNaN(event.currentTarget.valueAsNumber) ? undefined : event.currentTarget.valueAsNumber)} />
	</label>
</fieldset>
