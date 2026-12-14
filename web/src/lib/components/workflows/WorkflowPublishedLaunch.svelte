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

	let { prepared, once, onstarted, onclose }: {
		prepared: WorkflowPreparedRevision;
		once?: WorkflowRunOnce;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const published = $derived({
		definitionId: prepared.revision.definitionId,
		revision: prepared.revision.revision,
	});
	const onceInputs = $derived(once?.inputs);
</script>

<WorkflowLaunchDialog
	title={once ? m.workflow_pr_run_once_title({ name: prepared.revision.name, revision: published.revision, subject: once.subject })
		: m.workflow_start_published_title({ name: prepared.revision.name, revision: published.revision })}
	source={() => ({ published })}
	inputSchema={once ? undefined : prepared.program?.inputs ?? {}}
	inputs={onceInputs ? () => ({ ok: true, value: onceInputs ?? {} }) : undefined}
	initialTarget={once?.target}
	initialBudget={once?.maxLaunches}
	receipt={workflows.publishedStartReceipt(published.definitionId, published.revision)}
	{onstarted}
	{onclose}
/>
