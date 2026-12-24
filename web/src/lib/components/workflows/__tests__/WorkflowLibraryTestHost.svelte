<script lang="ts">
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { untrack } from 'svelte';
	import {
		setAppShell,
		setRemoteSettings,
		setExecutors,
		setModelCatalog,
		setNotifications,
		setScheduledPrompts,
		setLocalSettings,
		setWorkflowWorkspace,
		setWorkspaceContext,
		setWorkspaceCoordinator,
	} from '$lib/context';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
	import type { ScheduledPromptsStore } from '$lib/scheduling/scheduled-prompts-store.svelte.js';
	import type { AppShellStore } from '$lib/stores/app-shell.svelte.js';
	import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import type { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
	import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
	import WorkflowModal from '../WorkflowModal.svelte';
	import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import WorkflowLibrary from '../WorkflowLibrary.svelte';

	let {
		modal = false,
		onviewruns,
		workflows,
		workspace,
		notifications,
		appShell,
		schedules,
		executors,
		workspaceContext,
		modelCatalog,
		visible = true,
		presentation = 'window-1',
	}: {
		modal?: boolean;
		onviewruns: (id: string) => void;
		workflows: WorkflowWorkspace;
		workspace: Pick<WorkspaceCoordinator, 'openWorkflowSurface'>;
		notifications: NotificationsStore;
		appShell: AppShellStore;
		schedules: ScheduledPromptsStore;
		executors: ExecutorsStore;
		workspaceContext: WorkspaceContextStore;
		modelCatalog?: ModelCatalogStore;
		visible?: boolean;
		presentation?: 'mobile' | `window-${string}`;
	} = $props();
	untrack(() => {
		setLocalSettings(new LocalSettingsStore());
		setWorkflowWorkspace(workflows);
		setWorkspaceCoordinator(workspace as WorkspaceCoordinator);
		setNotifications(notifications);
		setAppShell(appShell);
		setScheduledPrompts(schedules);
		setRemoteSettings(createRemoteSettingsStore());
		setExecutors(executors);
		setModelCatalog(modelCatalog ?? new ModelCatalogStore());
		setWorkspaceContext(workspaceContext);
	});
</script>

{#if modal}
	<WorkflowModal {presentation} {onviewruns} />
{:else}
	<WorkflowLibrary {onviewruns} {visible} {presentation} />
{/if}
