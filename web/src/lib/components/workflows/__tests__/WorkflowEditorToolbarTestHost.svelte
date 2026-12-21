<script lang="ts">
	import { untrack } from 'svelte';
	import {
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
