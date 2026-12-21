<script lang="ts">
	import type { WorkflowModelSpec } from '$shared/workflow-types';
	import WorkflowRoleModel from './WorkflowRoleModel.svelte';

	let {
		name,
		executorId,
		value,
		inherited,
		ondefaultexecutor,
		onpending,
		disabled = false,
		onchange,
	}: {
		name: string;
		executorId: string;
		value?: WorkflowModelSpec;
		inherited?: WorkflowModelSpec;
		ondefaultexecutor?: (id: string) => void;
		onpending?: (pending: boolean) => void;
		disabled?: boolean;
		onchange: (value: WorkflowModelSpec | undefined) => void;
	} = $props();
	let chosen = $state<string>();
	const current = $derived(value?.executorId ?? chosen ?? inherited?.executorId ?? executorId);

	function switchExecutor(id: string) {
		if (disabled || id === current) return;
		if (ondefaultexecutor && !chosen) {
			ondefaultexecutor(id);
			return;
		}
		chosen = id;
		onpending?.(true);
		onchange(undefined);
	}
</script>

<div class="grid min-w-0 gap-1" data-workflow-role={name}>
	<WorkflowRoleModel
		{name}
		executorId={current}
		value={value ?? (chosen ? undefined : inherited)}
		{disabled}
		onexecutor={switchExecutor}
		clearable={!!value || !!chosen}
		onchange={(next) => {
			chosen = undefined;
			onpending?.(false);
			onchange(next);
		}}
	/>
</div>
