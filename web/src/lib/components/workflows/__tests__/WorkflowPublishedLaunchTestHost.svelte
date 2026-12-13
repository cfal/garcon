<script lang="ts">
	import { untrack } from 'svelte';
	import { setExecutors, setModelCatalog, setWorkspaceContext } from '$lib/context';
	import type { WorkflowRun, WorkflowSchema } from '$shared/workflow-types';
	import type { WorkflowStartReceipt } from '$lib/workflows/launch/workflow-launch.svelte.js';
	import WorkflowLaunchDialog from '../WorkflowLaunchDialog.svelte';

	let {
		receipt,
		revision,
		inputSchema,
		onstarted,
	}: {
		receipt: WorkflowStartReceipt;
		revision: number;
		inputSchema: WorkflowSchema;
		onstarted: (run: WorkflowRun) => void;
	} = $props();
	untrack(() => {
		setExecutors({
			executors: [
				{ id: 'local', label: 'Local' },
				{ id: 'remote-shared', label: 'Shared executor' },
				{ id: 'remote-default', label: 'Other executor' },
			],
		} as unknown as Parameters<typeof setExecutors>[0]);
		const agentsByExecutor: Record<string, string[]> = {
			local: ['shell'],
			'remote-shared': ['synthetic-other', 'shell'],
			'remote-default': ['synthetic-default'],
		};
		setModelCatalog({
			forExecutor: (executorId: string) => ({
				getSelectableAgents: () => agentsByExecutor[executorId] ?? [],
				getAgentLabel: (id: string) => (id === 'shell' ? 'Shell' : id),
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
