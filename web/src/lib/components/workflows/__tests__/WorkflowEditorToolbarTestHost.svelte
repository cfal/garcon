<script lang="ts">
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
	import { nativeCatalogAgent } from '../../../../test/model-catalog';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { untrack } from 'svelte';
	import {
		setAppShell,
		setRemoteSettings,
		setExecutors,
		setModelCatalog,
		setNotifications,
		setWorkflowWorkspace,
		setWorkspaceContext,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import WorkflowEditorToolbar from '../WorkflowEditorToolbar.svelte';

	let {
		session,
		workflows,
		visible,
		coordinator,
		notifications,
		presentation = 'window-main',
	}: {
		session: WorkflowDraftSession;
		workflows: WorkflowWorkspace;
		visible: boolean;
		coordinator?: WorkspaceCoordinator;
		notifications?: NotificationsStore;
		presentation?: WorkspaceWindowId | 'mobile';
	} = $props();
	untrack(() => {
		setAppShell(createAppShellStore());
		setRemoteSettings(createRemoteSettingsStore());
		setExecutors({
			executors: [{ id: 'local', label: 'Local' }],
			get: () => undefined,
			pathContextKey: (id: string) => id,
			filesAvailable: () => false,
			isReady: () => true,
		} as unknown as Parameters<typeof setExecutors>[0]);
		const catalog = new ModelCatalogStore();
		catalog.agentModels = { claude: [{ value: 'example', label: 'Example' }] };
		catalog.agentMetadata = { claude: nativeCatalogAgent('claude', catalog.agentModels.claude) };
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
		setWorkspaceCoordinator(
			coordinator ??
				({
					closeSurface: async () => true,
					openWorkflowSurface: async () => true,
				} as unknown as WorkspaceCoordinator),
		);
		setNotifications(
			notifications ??
				({ error: () => undefined } as unknown as Parameters<typeof setNotifications>[0]),
		);
	});
</script>

<WorkflowEditorToolbar {session} {presentation} {visible} />
