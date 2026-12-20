<script lang="ts">
	import type { WorkflowRunDefaults } from '$shared/workflow-types';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { setModelCatalog } from '$lib/context';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { nativeCatalogAgent } from '../../../../test/model-catalog';
	import RunDefaults from '../WorkflowRunDefaults.svelte';

	let { defaults, onchange, executorId = 'local' }: { executorId?: string; defaults?: WorkflowRunDefaults; onchange: (value: WorkflowRunDefaults) => void } = $props();
	setExecutorsTestContext();
	const catalog = new ModelCatalogStore();
	catalog.agentModels = {
		claude: [{ value: 'opus', label: 'Opus' }],
		codex: [{ value: 'gpt-5.5', label: 'GPT-5.5' }],
	};
	catalog.agentMetadata = {
		claude: { ...nativeCatalogAgent('claude', catalog.agentModels.claude), label: 'Claude' },
		codex: { ...nativeCatalogAgent('codex', catalog.agentModels.codex), label: 'Codex', supportedThinkingModes: ['none', 'high'] },
	};
	catalog.lastValidatedAt = Date.now();
	setModelCatalog(catalog);
</script>

<RunDefaults {executorId} {defaults} {onchange} />
