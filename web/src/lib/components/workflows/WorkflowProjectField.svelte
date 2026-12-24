<script lang="ts">
	import { getExecutors } from '$lib/context';
	import type { WorkflowProjectSpec } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowLaunchExecutor from './WorkflowLaunchExecutor.svelte';
	import WorkflowProjectPath from './WorkflowProjectPath.svelte';

	let {
		name,
		executorId,
		value,
		allowNew = false,
		disabled = false,
		onchange,
	}: {
		name: string;
		executorId: string;
		value?: WorkflowProjectSpec;
		allowNew?: boolean;
		disabled?: boolean;
		onchange: (project: WorkflowProjectSpec) => void;
	} = $props();

	const executors = getExecutors();
	const id = $props.id();
	const pathLabel = $derived(m.chat_new_chat_project_path());
	const redundantLegend = $derived(name === pathLabel || name === 'project' || name === 'project_path');
	let chosen = $state<string>();
	const target = $derived({
		executorId: value?.executorId ?? chosen ?? executorId,
		projectPath: value?.projectPath ?? '',
		agentId: '',
	});
	function select({ executorId, projectPath }: typeof target) {
		if (disabled) return;
		chosen = executorId;
		onchange({ kind: 'project', executorId, projectPath });
	}
</script>

<fieldset class="grid min-w-0 gap-2" data-workflow-project-input={name}>
	<legend class="break-all text-sm font-medium" class:sr-only={redundantLegend}>{name}</legend>
	<WorkflowLaunchExecutor
		executorId={target.executorId}
		{disabled}
		onchange={(id) => select({ executorId: id, projectPath: '', agentId: '' })}
	/>
	<label for={id} class="text-sm">{pathLabel}</label>
	{#key executors.pathContextKey(target.executorId)}
		<WorkflowProjectPath {id} {target} {disabled} launchLayout={false} ontarget={select} />
	{/key}
	{#if allowNew}
		<p class="text-xs text-muted-foreground">{m.workflow_project_allow_new()}</p>
	{/if}
</fieldset>
