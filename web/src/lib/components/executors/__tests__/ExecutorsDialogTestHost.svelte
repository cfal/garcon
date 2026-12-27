<script lang="ts">
	import { untrack } from 'svelte';
	import { setAppShell, setExecutors, setTransientLayers } from '$lib/context';
	import { createAppShellStore, type AppShellStore } from '$lib/stores/app-shell.svelte';
	import { ExecutorsStore } from '$lib/executors/executors-store.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { AuthStore } from '$lib/stores/auth.svelte';
	import { activeAuthStore, setAuthTestContext } from '$lib/components/auth/__tests__/auth-test-context';
	import ExecutorsSection from '../ExecutorsSection.svelte';

	let {
		appShell = createAppShellStore(),
		auth = activeAuthStore(),
	}: { appShell?: AppShellStore; auth?: AuthStore } = $props();
	setAuthTestContext(untrack(() => auth));
	setAppShell(untrack(() => appShell));
	setExecutors(new ExecutorsStore());
	setTransientLayers(new TransientLayerRegistry(new WorkspaceInteractionGate()));
</script>

<button onclick={() => appShell.openSettings()}>Open executors</button>
{#if appShell.showSettings}
	<Dialog.Root open={appShell.showSettings} onOpenChange={(open) => { if (!open) appShell.closeSettings(); }}>
		<Dialog.Content>
			<Dialog.Title>Settings</Dialog.Title>
			<ExecutorsSection />
		</Dialog.Content>
	</Dialog.Root>
{/if}
