<script lang="ts">
	import type { WorkflowRun } from '$shared/workflow-types';
	import { getWorkflowWorkspace } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import WorkflowLaunchDialog from './WorkflowLaunchDialog.svelte';

	let { prepared, onstarted, onclose }: {
		prepared: WorkflowPreparedRevision;
		onstarted: (run: WorkflowRun) => void;
		onclose: () => void;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const published = $derived({
		definitionId: prepared.revision.definitionId,
		revision: prepared.revision.revision,
	});
</script>

<WorkflowLaunchDialog
	title={m.workflow_start_published_title({ name: prepared.revision.name, revision: published.revision })}
	source={() => ({ published })}
	inputSchema={prepared.program?.inputs ?? {}}
	receipt={workflows.publishedStartReceipt(published.definitionId, published.revision)}
	{onstarted}
	{onclose}
/>
