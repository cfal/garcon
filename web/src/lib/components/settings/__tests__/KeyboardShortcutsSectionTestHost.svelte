<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { setAppShell, setLocalSettings, setTransientLayers } from '$lib/context';
	import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import KeyboardShortcutsSection from '../KeyboardShortcutsSection.svelte';

	interface KeyboardShortcutsSectionTestHostProps {
		transients?: TransientLayerRegistry;
		provideAppShell?: boolean;
		isMobile?: boolean;
	}

	let {
		transients = new TransientLayerRegistry(new WorkspaceInteractionGate()),
		provideAppShell = false,
		isMobile = false,
	}: KeyboardShortcutsSectionTestHostProps = $props();

	const localSettings = createLocalSettingsStore();
	const appShell = createAppShellStore();
	appShell.isMobile = untrack(() => isMobile);
	if (untrack(() => provideAppShell)) setAppShell(appShell);
	setLocalSettings(localSettings);
	setTransientLayers(untrack(() => transients));
	$effect(() => {
		appShell.isMobile = isMobile;
	});
	onDestroy(() => localSettings.destroy());
</script>

<KeyboardShortcutsSection />
