<script module lang="ts">
	import type { JsonObject } from '$shared/json';
	import type { WorkflowTarget } from '$shared/workflow-types';

	export interface WorkflowRunOnce {
		target: WorkflowTarget;
		inputs: JsonObject;
		maxLaunches: number;
		subject: string;
	}
</script>

<script lang="ts">
	import type { WorkflowRun } from '$shared/workflow-types';
	import { getWorkflowWorkspace } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import WorkflowLaunchDialog from './WorkflowLaunchDialog.svelte';

	let { prepared, once, earlier = false, onstarted, onclose }: {
		prepared: WorkflowPreparedRevision;
		once?: WorkflowRunOnce;
		earlier?: boolean;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const published = $derived({
		definitionId: prepared.revision.definitionId,
		revision: prepared.revision.revision,
	});
	const onceInputs = $derived(once?.inputs);
	const title = $derived.by(() => {
		const name = prepared.revision.name;
		if (once) {
			return earlier
				? m.workflow_saved_launch_earlier_run_once_title({ name, subject: once.subject })
				: m.workflow_saved_launch_run_once_title({ name, subject: once.subject });
		}
		return earlier
			? m.workflow_saved_launch_earlier_title({ name })
			: m.workflow_saved_launch_title({ name });
	});
</script>

<WorkflowLaunchDialog
	{title}
	source={() => ({ published })}
	inputSchema={once ? undefined : prepared.program?.inputs ?? {}}
	inputs={onceInputs ? () => ({ ok: true, value: onceInputs ?? {} }) : undefined}
	initialTarget={once?.target}
	initialBudget={once?.maxLaunches}
	receipt={workflows.publishedStartReceipt(published.definitionId, published.revision)}
	{earlier}
	{onstarted}
	{onclose}
/>
