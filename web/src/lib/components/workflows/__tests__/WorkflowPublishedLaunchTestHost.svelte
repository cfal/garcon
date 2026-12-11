<script lang="ts">
	import { untrack } from 'svelte';
	import { setExecutors, setModelCatalog, setWorkspaceContext } from '$lib/context';
	import type { WorkflowRun, WorkflowSchema } from '$shared/workflow-types';
	import type { WorkflowIntentReceipt } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import WorkflowLaunchDialog from '../WorkflowLaunchDialog.svelte';

	let {
		receipt,
		revision,
		inputSchema,
		onstarted,
	}: {
		receipt: WorkflowIntentReceipt;
		revision: number;
		inputSchema: WorkflowSchema;
		onstarted: (run: WorkflowRun) => void;
	} = $props();
	untrack(() => {
		setExecutors({ executors: [{ id: 'local', label: 'Local' }] } as unknown as Parameters<typeof setExecutors>[0]);
		setModelCatalog({
			forExecutor: () => ({ getSelectableAgents: () => ['shell'], getAgentLabel: () => 'Shell' }),
		} as unknown as Parameters<typeof setModelCatalog>[0]);
		setWorkspaceContext({
			current: { executorId: 'local', projectPath: '/synthetic/project', chatId: 'chat', target: null },
		} as unknown as Parameters<typeof setWorkspaceContext>[0]);
	});
	const published = untrack(() => ({ definitionId: 'definition-synthetic', revision }));
</script>

<WorkflowLaunchDialog
	title="Start Synthetic choice revision"
	source={() => ({ published })}
	{inputSchema}
	{receipt}
	{onstarted}
	onclose={() => undefined}
/>
