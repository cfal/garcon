<script lang="ts">
	import type { WorkflowModelSpec } from '$shared/workflow-types';
	import type { WorkflowLaunchState } from '$lib/workflows/launch/workflow-launch.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowLaunchRole from './WorkflowLaunchRole.svelte';

	let {
		launch,
		inheritedModel,
		ondefaultexecutor,
		onpending,
	}: {
		launch: WorkflowLaunchState;
		inheritedModel?: WorkflowModelSpec;
		ondefaultexecutor?: (id: string) => void;
		onpending: (pending: boolean) => void;
	} = $props();
</script>

<div class="min-w-0 space-y-1.5" data-workflow-launch-model>
	<WorkflowLaunchRole
		name={m.workflow_launch_model_label()}
		executorId={launch.executorId}
		value={launch.modelSpec}
		inherited={inheritedModel}
		disabled={launch.starting}
		{ondefaultexecutor}
		{onpending}
		onchange={(selection) => (launch.modelSpec = selection)}
	/>
	<p class="text-xs leading-relaxed text-muted-foreground">{m.workflow_launch_model_help()}</p>
</div>
