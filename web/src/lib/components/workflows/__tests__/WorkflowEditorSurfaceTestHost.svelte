<script lang="ts">
	import { remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { nativeCatalogAgent } from '../../../../test/model-catalog';
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
	import { untrack } from 'svelte';
	import {
		setAppShell,
		setRemoteSettings,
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
		setAppShell(createAppShellStore());
		setRemoteSettings(createRemoteSettingsStore());
		setExecutors({
			executors: [{ id: 'local', label: 'Local' }, remoteExecutor],
			label: (id: string) => id === remoteExecutor.id ? remoteExecutor.label : id,
			get: () => undefined,
			pathContextKey: (id: string) => id,
			filesAvailable: () => false,
			isReady: (id: string) => id !== 'offline',
			refresh: async () => {},
		} as unknown as Parameters<typeof setExecutors>[0]);
		const catalog = new ModelCatalogStore();
		catalog.agentModels = { claude: [{ value: 'example', label: 'Example' }] };
		catalog.agentMetadata = {
			claude: { ...nativeCatalogAgent('claude', catalog.agentModels.claude), label: 'Claude' },
		};
		catalog.lastValidatedAt = Date.now();
		setModelCatalog(catalog);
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
