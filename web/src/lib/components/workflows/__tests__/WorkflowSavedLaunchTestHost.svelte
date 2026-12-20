<script lang="ts">
	import { untrack } from 'svelte';
	import { setExecutors, setModelCatalog, setWorkflowWorkspace, setWorkspaceContext } from '$lib/context';
	import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
	import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
	import type { WorkflowRun, WorkflowSchema } from '$shared/workflow-types';
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import type { WorkflowStartReceipt } from '$lib/workflows/launch/workflow-launch.svelte.js';
	import type { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
	import WorkflowSavedLaunch from '../WorkflowSavedLaunch.svelte';

	let {
		receipt,
		revision,
		name = 'Synthetic choice',
		inputSchema = {},
		earlier = false,
		onstarted,
		onReceiptRequest,
		project = { executorId: 'local', projectPath: '/synthetic/project' },
		targetContext,
	}: {
		receipt: WorkflowStartReceipt;
		revision: number;
		name?: string;
		inputSchema?: WorkflowSchema;
		earlier?: boolean;
		onstarted: (run: WorkflowRun) => void;
		onReceiptRequest?: (definitionId: string, revision: number) => void;
		project?: { executorId: string; projectPath: string };
		targetContext?: { executors: ExecutorsStore; catalog: ModelCatalogStore };
	} = $props();
	untrack(() => {
		setExecutors(targetContext?.executors ?? {
			executors: [
				{ id: 'local', label: 'Local' },
				{ id: 'remote-shared', label: 'Shared executor' },
				{ id: 'remote-default', label: 'Other executor' },
			],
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
			definitionId: 'definition-synthetic',
			name,
			revision,
			bundleDigest: 'sha256:bundle',
		},
		bundle: {
			semanticsVersion: WORKFLOW_SEMANTICS,
			entry: 'main.py',
			files: { 'main.py': 'return {}' },
		},
		program: { name, inputs: inputSchema, actions: [] },
		diagnostics: [],
	}));
</script>

<WorkflowSavedLaunch {prepared} {earlier} {onstarted} onclose={() => undefined} />
