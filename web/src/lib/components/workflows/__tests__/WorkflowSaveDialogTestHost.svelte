<script lang="ts">
	import { untrack } from 'svelte';
	import { setWorkflowWorkspace } from '$lib/context';
	import type { WorkflowDefinition } from '$shared/workflow-types';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import WorkflowSaveDialog from '../WorkflowSaveDialog.svelte';

	let {
		workflows,
		session,
		asCopy = false,
		onclose,
		onsaved,
	}: {
		workflows: WorkflowWorkspace;
		session: WorkflowDraftSession;
		asCopy?: boolean;
		onclose: () => void;
		onsaved: (definition: WorkflowDefinition, current: boolean) => void;
	} = $props();
	untrack(() => {
		setWorkflowWorkspace(workflows);
	});
</script>

<WorkflowSaveDialog {session} {asCopy} {onclose} {onsaved} />
