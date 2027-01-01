<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import {
		setAppShell,
		setLocalSettings,
		setTransientLayers,
		setWorkspaceShortcuts,
	} from '$lib/context';
	import { createLocalSettingsStore } from '$lib/stores/local-settings.svelte';
	import { createAppShellStore } from '$lib/stores/app-shell.svelte';
	import { NavigationStore } from '$lib/stores/navigation';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import { WorkspaceShortcutDispatcher } from '$lib/workspace/workspace-shortcuts';
	import type { ClipboardShortcutPorts } from '$lib/workspace/clipboard-shortcuts.js';
	import KeyboardShortcuts from '$lib/components/shared/KeyboardShortcuts.svelte';
	import KeyboardShortcutsSection from '../KeyboardShortcutsSection.svelte';

	interface KeyboardShortcutsSectionTestHostProps {
		transients?: TransientLayerRegistry;
		provideAppShell?: boolean;
		isMobile?: boolean;
		clipboard?: ClipboardShortcutPorts;
	}

	let {
		transients = new TransientLayerRegistry(new WorkspaceInteractionGate()),
		provideAppShell = false,
		isMobile = false,
		clipboard,
	}: KeyboardShortcutsSectionTestHostProps = $props();

	const localSettings = createLocalSettingsStore();
	const appShell = createAppShellStore();
	appShell.isMobile = untrack(() => isMobile);
	if (untrack(() => provideAppShell)) setAppShell(appShell);
	setLocalSettings(localSettings);
	setTransientLayers(untrack(() => transients));
	const clipboardPorts = untrack(() => clipboard);
	if (clipboardPorts) {
		setWorkspaceShortcuts(
			new WorkspaceShortcutDispatcher({
				workspace: {
					focusOwner: { kind: 'chat-list' },
					isSurfacePresented: () => true,
					focusPreviousTabInFocusedWindow: () => true,
					focusNextTabInFocusedWindow: () => true,
					cycleWindowFocus: () => undefined,
					toggleWindowFullscreen: async () => undefined,
					isMobile: false,
					layout: { surface: () => null },
				},
				transients: untrack(() => transients),
				appShell,
				navigation: new NavigationStore(),
				commands: { execute: async () => false, isEnabled: () => false },
				localSettings,
				clipboard: clipboardPorts,
				onError: () => undefined,
			}),
		);
	}
	$effect(() => {
		appShell.isMobile = isMobile;
	});
	onDestroy(() => localSettings.destroy());
</script>

{#if clipboardPorts}
	<KeyboardShortcuts />
{/if}
<KeyboardShortcutsSection />
