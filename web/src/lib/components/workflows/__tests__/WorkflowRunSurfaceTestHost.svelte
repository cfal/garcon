<script lang="ts">
	import { untrack } from 'svelte';
	import {
		setLocalSettings,
		setWorkflowWorkspace,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import {
		setSurfaceFrameBridge,
		SurfaceFrameBridge,
	} from '$lib/workspace/surface-frame-context.js';
	import WorkflowRunSurface from '../WorkflowRunSurface.svelte';

	let {
		workflows,
		workspace,
		settings,
		runId,
		visible = true,
	}: {
		workflows: Pick<WorkflowWorkspace, 'run' | 'ownerReady'>;
		workspace: Pick<WorkspaceCoordinator, 'closeSurface' | 'showChatInWindow' | 'showChatInCurrentWindow'>;
		settings: LocalSettingsStore;
		runId: string;
		visible?: boolean;
	} = $props();
	const bridge = new SurfaceFrameBridge();
	untrack(() => {
		setWorkflowWorkspace(workflows as WorkflowWorkspace);
		setWorkspaceCoordinator(workspace as WorkspaceCoordinator);
		setLocalSettings(settings);
	});
	setSurfaceFrameBridge(() => bridge);
</script>

<WorkflowRunSurface surfaceId={`workflow-run:${runId}`} {runId} presentation="window-main" {visible} />
