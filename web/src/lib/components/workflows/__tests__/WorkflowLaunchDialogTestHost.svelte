<script lang="ts">
	import { untrack } from 'svelte';
	import { setExecutors, setModelCatalog, setWorkspaceContext } from '$lib/context';
	import { WORKFLOW_SEMANTICS } from '$shared/workflow-types';
	import type { WorkflowLaunchSource, WorkflowRun } from '$shared/workflow-types';
	import type { WorkflowStartReceipt } from '$lib/workflows/launch/workflow-launch.svelte.js';
	import WorkflowLaunchDialog from '../WorkflowLaunchDialog.svelte';

	let { receipt, onstarted }: {
		receipt: WorkflowStartReceipt;
		onstarted: (run: WorkflowRun) => void;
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
	});
	const draft: WorkflowLaunchSource = untrack(() => ({
		draft: {
			bundle: {
				semanticsVersion: WORKFLOW_SEMANTICS,
				entry: 'main.py',
				files: { 'main.py': 'return {}' },
			},
		},
	}));
</script>

<WorkflowLaunchDialog
	title="Test draft as a live run"
	source={() => draft}
	inputs={() => ({ ok: true, value: {} })}
	{receipt}
	{onstarted}
	onclose={() => undefined}
/>
