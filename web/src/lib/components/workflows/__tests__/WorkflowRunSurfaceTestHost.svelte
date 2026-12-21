<script lang="ts">
	import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
	import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
	import { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';
	import { untrack } from 'svelte';
	import {
		setExecutors,
		setModelCatalog,
		setWorkspaceContext,
		setChatSessions,
		setConversationUi,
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
		sessions = new ChatSessionsStore(),
		conversation = new ConversationUiState(),
	}: {
		workflows: Pick<WorkflowWorkspace, 'run' | 'ownerReady'>;
		workspace: Pick<WorkspaceCoordinator, 'closeSurface' | 'showChatInWindow' | 'showChatInCurrentWindow'>;
		settings: LocalSettingsStore;
		runId: string;
		visible?: boolean;
		sessions?: ChatSessionsStore;
		conversation?: ConversationUiState;
	} = $props();
	const bridge = new SurfaceFrameBridge();
	untrack(() => {
		setWorkflowWorkspace(workflows as WorkflowWorkspace);
		setWorkspaceCoordinator(workspace as WorkspaceCoordinator);
		setLocalSettings(settings);
		const catalog = new ModelCatalogStore();
		setModelCatalog(catalog);
		setExecutors(new ExecutorsStore(async () => []));
		setWorkspaceContext(new WorkspaceContextStore(sessions, catalog, {
			snapshotFor: () => ({ kind: 'unchecked' }),
		}));
		setChatSessions(sessions);
		setConversationUi(conversation);
	});
	setSurfaceFrameBridge(() => bridge);
</script>

<WorkflowRunSurface surfaceId={`workflow-run:${runId}`} {runId} presentation="window-main" {visible} />
