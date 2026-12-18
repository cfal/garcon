<script lang="ts">
	import { untrack } from 'svelte';
	import WorkspaceCloseGuard from '$lib/components/workspace/WorkspaceCloseGuard.svelte';
	import { setWorkspaceCoordinator, setTransientLayers } from '$lib/context';
	import type { WorkspaceCoordinator } from '../workspace-coordinator.svelte';
	import type { TransientLayerRegistry } from '../transient-layers.svelte';

	let {
		coordinator,
		transientLayers,
	}: {
		coordinator: WorkspaceCoordinator;
		transientLayers: TransientLayerRegistry;
	} = $props();
	untrack(() => {
		setWorkspaceCoordinator(coordinator);
		setTransientLayers(transientLayers);
	});
</script>

<WorkspaceCloseGuard />
