<script lang="ts">
	import type { WorkflowProgram, WorkflowRunDefaults } from '$shared/workflow-types';
	import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte.js';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import { setAppShell, setRemoteSettings, setTransientLayers, setModelCatalog } from '$lib/context';
	import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures.js';
	import { setExecutorsTestContext } from '$lib/executors/__tests__/executors-test-context';
	import { nativeCatalogAgent } from '../../../../test/model-catalog';
	import type { ComponentProps } from 'svelte';
	import WorkflowFixtureForm from '../WorkflowFixtureForm.svelte';
	import RunDefaults from '../WorkflowRunDefaults.svelte';

	let props: {
		program?: WorkflowProgram;
		executorId?: string;
		defaults?: WorkflowRunDefaults;
		onchange: (value: WorkflowRunDefaults) => void;
	} | { fixture: ComponentProps<typeof WorkflowFixtureForm> } = $props();
	const inventory = [localExecutor, remoteExecutor];
	setExecutorsTestContext(inventory);
	setAppShell(createAppShellStore());
	setRemoteSettings(createRemoteSettingsStore());
	setTransientLayers(new TransientLayerRegistry(new WorkspaceInteractionGate()));
	const catalog = new ModelCatalogStore();
	catalog.reconcileExecutors(inventory);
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

{#if 'fixture' in props}
	<WorkflowFixtureForm {...props.fixture} />
{:else}
	<RunDefaults {...props} executorId={props.executorId ?? 'local'} />
{/if}
