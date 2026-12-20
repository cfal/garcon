<script lang="ts">
	import { untrack } from 'svelte';
	import {
		setExecutors,
		setLocalSettings,
		setModelCatalog,
		setNotifications,
		setWorkflowWorkspace,
		setWorkspaceContext,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import {
		setSurfaceFrameBridge,
		type SurfaceFrameBridge,
	} from '$lib/workspace/surface-frame-context.js';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import WorkflowEditorSurface from '../WorkflowEditorSurface.svelte';

	let {
		workflows,
		settings,
		bridge,
		draftId,
		visible = true,
		presentation = 'mobile',
		heading,
	}: {
		workflows: WorkflowWorkspace;
		settings: LocalSettingsStore;
		bridge: SurfaceFrameBridge;
		draftId: string;
		visible?: boolean;
		presentation?: WorkspaceWindowId | 'mobile';
		heading?: 'inline' | 'external';
	} = $props();
	untrack(() => {
		setExecutors({
			executors: [{ id: 'local', label: 'Local' }],
			isReady: () => true,
		} as unknown as Parameters<typeof setExecutors>[0]);
		setModelCatalog({
			forExecutor: () => ({
				getSelectableAgents: () => ['shell'],
				getAgentLabel: (id: string) => (id === 'shell' ? 'Shell' : id),
				refreshIfStale: async () => {},
			}),
		} as unknown as Parameters<typeof setModelCatalog>[0]);
		setWorkspaceContext({
			current: {
				executorId: 'local',
				projectPath: '/synthetic/project',
				chatId: 'chat',
				target: null,
			},
		} as unknown as Parameters<typeof setWorkspaceContext>[0]);
		setWorkflowWorkspace(workflows);
		setWorkspaceCoordinator({ closeSurface: async () => true } as unknown as WorkspaceCoordinator);
		setLocalSettings(settings);
		setNotifications({ error: () => undefined } as unknown as Parameters<
			typeof setNotifications
		>[0]);
	});
	setSurfaceFrameBridge(() => bridge);
</script>

<WorkflowEditorSurface
	surfaceId={`workflow-editor:${draftId}`}
	{draftId}
	{presentation}
	{visible}
	{heading}
/>
