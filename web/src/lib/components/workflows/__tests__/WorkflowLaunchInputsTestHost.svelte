<script lang="ts">
	import { setModelCatalog } from '$lib/context';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import WorkflowLaunchInputs from '../WorkflowLaunchInputs.svelte';

	let {
		simulation,
		onchange,
	}: {
		simulation: boolean;
		onchange: (name: string, value: string) => void;
	} = $props();
	const inventory = [localExecutor, { ...remoteExecutor, availability: 'offline' as const }];
	setExecutorsTestContext(inventory);
	const catalog = new ModelCatalogStore();
	catalog.reconcileExecutors(inventory);
	catalog.lastValidatedAt = Date.now();
	setModelCatalog(catalog);
	let values = $state<Record<string, string>>({});
</script>

<WorkflowLaunchInputs
	schema={{ reviewer: 'model', instructions: 'text' }}
	executorId={remoteExecutor.id}
	{values}
	{simulation}
	disabled={false}
	onchange={(name, value) => {
		values[name] = value;
		onchange(name, value);
	}}
/>
