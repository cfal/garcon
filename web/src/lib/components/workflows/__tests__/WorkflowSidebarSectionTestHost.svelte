<script lang="ts">
	import { untrack } from 'svelte';
	import { setNotifications, setWorkflowWorkspace, setWorkspaceCoordinator } from '$lib/context';
	import { NotificationsStore } from '$lib/stores/notifications.svelte';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import WorkflowSidebarSection from '../WorkflowSidebarSection.svelte';

	let {
		workflows,
		workspace,
	}: {
		workflows: WorkflowWorkspace;
		workspace: Pick<WorkspaceCoordinator, 'openWorkflowSurface'>;
	} = $props();
	untrack(() => {
		setWorkflowWorkspace(workflows);
		setWorkspaceCoordinator(workspace as WorkspaceCoordinator);
		setNotifications(new NotificationsStore());
	});
</script>

<WorkflowSidebarSection />
