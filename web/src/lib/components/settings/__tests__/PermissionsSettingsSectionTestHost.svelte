<script lang="ts">
	import { untrack } from 'svelte';
	import { setAppShell, setExecutors, setRemoteSettings } from '$lib/context';
	import type { AppShellStore } from '$lib/stores/app-shell.svelte';
	import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import type { ExecutorsStore } from '$lib/executors/executors-store.svelte';
	import PermissionsSettingsSection from '../PermissionsSettingsSection.svelte';

	let {
		appShell,
		remoteSettings,
		executors,
	}: {
		appShell: AppShellStore;
		remoteSettings: RemoteSettingsStore;
		executors: ExecutorsStore;
	} = $props();

	untrack(() => {
		setAppShell(appShell);
		setRemoteSettings(remoteSettings);
		setExecutors(executors);
	});
</script>

<div data-test-scroll-pane class="overflow-y-auto">
	<PermissionsSettingsSection />
</div>
