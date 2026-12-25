<script lang="ts">
	import { untrack } from 'svelte';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte';
	import {
		setAppShell,
		setLocalSettings,
		setRemoteSettings,
		setTransientLayers,
	} from '$lib/context';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
	import { createRemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import SidebarDisplayDialog from '../SidebarDisplayDialog.svelte';
	let {
		settings,
		isMobile = false,
		transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate()),
	}: {
		settings: LocalSettingsStore;
		isMobile?: boolean;
		transientLayers?: TransientLayerRegistry;
	} = $props();
	const shell = createAppShellStore();
	shell.isMobile = untrack(() => isMobile);
	setAppShell(shell);
	let open = $state(true);
	setLocalSettings(untrack(() => settings));
	setRemoteSettings(createRemoteSettingsStore());
	const layers = untrack(() => transientLayers);
	setTransientLayers(layers);
</script>

<svelte:window onkeydowncapture={(event) => layers.handleEscape(event)} />
{#if open}<SidebarDisplayDialog onClose={() => (open = false)} />{/if}
