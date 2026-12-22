<script lang="ts">
	import { createWorkspaceSurfaceCatalog } from '../workspace-surface-catalog.svelte.js';

	let { surfaceId }: { surfaceId: string } = $props();
	const catalog = createWorkspaceSurfaceCatalog(() => {});
</script>

<span data-testid="tab-label">{catalog.label(surfaceId)}</span>
