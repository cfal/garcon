<script lang="ts">
	import type { JsonObject } from '$shared/json';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
	import { untrack } from 'svelte';
	import { createChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
	import { setChatSessions, setAppShell, setRemoteSettings, setTransientLayers, setExecutors, setModelCatalog, setWorkflowWorkspace, setWorkspaceContext } from '$lib/context';
	import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
	import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
	import type { WorkflowBudget, WorkflowTarget, WorkflowAction, WorkflowRun, WorkflowRunDefaults, WorkflowSchema } from '$shared/workflow-types';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import type { WorkflowStartReceipt } from '$lib/workflows/launch/workflow-launch.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import WorkflowSavedLaunch from '../WorkflowSavedLaunch.svelte';

	let {
		previousInputs,
		previousTarget,
		previousBudget,
		receipt,
		revision,
		name = 'Synthetic choice',
		inputSchema = {},
		actions = [{id: 'review', kind: 'agent', choices: [], signals: {}, settings: { model: 'fixed-model', inheritsProject: true }}],
		runDefaults,
		earlier = false,
		onstarted,
		onReceiptRequest,
		project = { executorId: 'local', projectPath: '/synthetic/project' },
		remoteSettings = createRemoteSettingsStore(),
		isMobile = false,
		targetContext,
	}: {
		previousInputs?: JsonObject;
		previousTarget?: WorkflowTarget;
		previousBudget?: WorkflowBudget;
		receipt: WorkflowStartReceipt;
		revision: number;
		name?: string;
		inputSchema?: WorkflowSchema;
		actions?: WorkflowAction[];
		runDefaults?: WorkflowRunDefaults;
		earlier?: boolean;
		onstarted: (run: WorkflowRun) => void;
		onReceiptRequest?: (definitionId: string, revision: number) => void;
		project?: { executorId: string; projectPath: string };
		remoteSettings?: ReturnType<typeof createRemoteSettingsStore>;
		isMobile?: boolean;
		targetContext?: { executors: ExecutorsStore; catalog: ModelCatalogStore };
	} = $props();
	untrack(() => {
		const shell = createAppShellStore();
		shell.isMobile = isMobile;
		setAppShell(shell);
		setChatSessions(createChatSessionsStore());
		setTransientLayers(new TransientLayerRegistry(new WorkspaceInteractionGate()));
		setRemoteSettings(remoteSettings);
		setExecutors(targetContext?.executors ?? {
			executors: [
				{ id: 'local', label: 'Local' },
				{ id: 'remote-shared', label: 'Shared executor' },
				{ id: 'remote-default', label: 'Other executor' },
			],
			get: (id: string) => id === 'remote-default' ? { label: 'Other executor', projectBasePath: '/worker' } : undefined,
			pathContextKey: (id: string) => id,
			filesAvailable: (id: string) => id === 'remote-default',
			label: (id: string) => id,
			supportsDirectoryCreation: () => false,
			isReady: () => true,
		} as unknown as Parameters<typeof setExecutors>[0]);
		const agentsByExecutor: Record<string, string[]> = {
			local: ['shell'],
			'remote-shared': ['synthetic-other', 'shell'],
			'remote-default': ['synthetic-default'],
		};
		setModelCatalog(targetContext?.catalog ?? {
			forExecutor: (executorId: string) => ({
				getSelectableAgents: () => agentsByExecutor[executorId] ?? [],
				getAgentLabel: (id: string) => (id === 'shell' ? 'Shell' : id),
				refreshIfStale: async () => {},
			}),
		} as unknown as Parameters<typeof setModelCatalog>[0]);
		setWorkspaceContext({
			current: {
				...project,
				chatId: 'chat',
				target: null,
			},
		} as unknown as Parameters<typeof setWorkspaceContext>[0]);
		setWorkflowWorkspace({
			publishedStartReceipt: (definitionId: string, revision: number) => {
				onReceiptRequest?.(definitionId, revision);
				return receipt;
			},
		} as unknown as WorkflowWorkspace);
	});
	const prepared: WorkflowPreparedRevision = untrack(() => ({
		revision: {
			definitionId: 'definition-synthetic', savedByChatId: '1000000000000001',
			name,
			revision,
			bundleDigest: 'sha256:bundle',
		},
		bundle: {
			semanticsVersion: WORKFLOW_SEMANTICS,
			runDefaults,
			entry: 'main.py',
			files: { 'main.py': 'return {}' },
		},
		program: { name, inputs: inputSchema, actions },
		diagnostics: [],
	}));
</script>

<WorkflowSavedLaunch {previousInputs} {previousTarget} {previousBudget} {prepared} {earlier} {onstarted} onclose={() => undefined} />
