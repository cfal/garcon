<script lang="ts">
	import type { JsonObject } from '$shared/json';
	import type { WorkflowRun } from '$shared/workflow-types';
	import { getWorkflowWorkspace } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import WorkflowLaunchDialog from './WorkflowLaunchDialog.svelte';

	let { previousInputs, prepared, earlier = false, onstarted, onclose }: {
		previousInputs?: JsonObject;
		prepared: WorkflowPreparedRevision;
		earlier?: boolean;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const published = $derived({
		definitionId: prepared.revision.definitionId,
		revision: prepared.revision.revision,
	});
	const defaults = $derived(prepared.bundle.runDefaults);
	const title = $derived.by(() => {
		const name = prepared.revision.name;
		return earlier
			? m.workflow_saved_launch_earlier_title({ name })
			: m.workflow_saved_launch_title({ name });
	});
</script>

{#key published}
<WorkflowLaunchDialog
	{title}
	source={() => ({ published })}
	inputSchema={prepared.program?.inputs ?? {}}
	{defaults}
	{previousInputs}
	actions={prepared.program?.actions ?? []}
	receipt={workflows.publishedStartReceipt(published.definitionId, published.revision)}
	{earlier}
	{onstarted}
	{onclose}
/>
{/key}
