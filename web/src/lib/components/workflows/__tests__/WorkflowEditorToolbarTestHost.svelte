<script lang="ts">
	import { untrack } from 'svelte';
	import { setNotifications, setWorkflowWorkspace, setWorkspaceCoordinator } from '$lib/context';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import WorkflowEditorToolbar from '../WorkflowEditorToolbar.svelte';

	let { session, visible }: { session: WorkflowDraftSession; visible: boolean } = $props();
	untrack(() => {
		setWorkflowWorkspace({} as WorkflowWorkspace);
		setWorkspaceCoordinator({} as WorkspaceCoordinator);
		setNotifications({ error: () => undefined } as unknown as Parameters<typeof setNotifications>[0]);
	});
</script>

<WorkflowEditorToolbar {session} presentation="window-main" {visible} />
