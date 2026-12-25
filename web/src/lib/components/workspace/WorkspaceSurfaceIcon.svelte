<script lang="ts">
	import { WORKSPACE_SURFACE_ICONS } from './workspace-surface-presentation.js';
	import type { ActiveSurfaceKind } from '$lib/workspace/surface-types.js';

	let { kind, size }: { kind: ActiveSurfaceKind; size?: number } = $props();

	const Icon = $derived(WORKSPACE_SURFACE_ICONS[kind]);
	const iconClass = $derived(size === undefined ? 'h-3.5 w-3.5 shrink-0' : 'shrink-0');
</script>

<Icon class={iconClass} {size} />
