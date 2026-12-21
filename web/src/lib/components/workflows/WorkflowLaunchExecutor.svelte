<script lang="ts">
	import { getExecutors } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';

	let {
		executorId,
		disabled,
		onchange,
	}: {
		executorId: string;
		disabled: boolean;
		onchange: (id: string) => void;
	} = $props();
	const executors = getExecutors();
	const options = $derived(executors.executors);
</script>

{#if options.length !== 1 || options[0]?.id !== executorId}
	<label class="grid min-w-0 gap-1 text-sm">
		{m.workflow_launch_executor()}
		<select
			class="workflow-input text-base"
			{disabled}
			value={executorId}
			onchange={(event) => onchange(event.currentTarget.value)}
		>
			{#if !options.some(({ id }) => id === executorId)}
				<option value={executorId} disabled>{executorId}</option>
			{/if}
			{#each options as executor (executor.id)}
				<option value={executor.id}>{executor.label}</option>
			{/each}
		</select>
	</label>
{/if}
