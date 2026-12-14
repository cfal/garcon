<script lang="ts">
	import { untrack } from 'svelte';
	import {
		setLocalSettings,
		setNotifications,
		setWorkflowWorkspace,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import { setSurfaceFrameBridge, type SurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
	import WorkflowEditorSurface from '../WorkflowEditorSurface.svelte';

	let {
		workflows,
		settings,
		bridge,
		draftId,
		visible = true,
	}: {
		workflows: WorkflowWorkspace;
		settings: LocalSettingsStore;
		bridge: SurfaceFrameBridge;
		draftId: string;
		visible?: boolean;
	} = $props();
	untrack(() => {
		setWorkflowWorkspace(workflows);
		setWorkspaceCoordinator({ closeSurface: async () => true } as unknown as WorkspaceCoordinator);
		setLocalSettings(settings);
		setNotifications({ error: () => undefined } as unknown as Parameters<typeof setNotifications>[0]);
	});
	setSurfaceFrameBridge(() => bridge);
</script>

<WorkflowEditorSurface surfaceId={`workflow-editor:${draftId}`} {draftId} presentation="mobile" {visible} />
