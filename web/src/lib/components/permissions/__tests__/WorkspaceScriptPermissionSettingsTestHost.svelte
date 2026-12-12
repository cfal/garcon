<script lang="ts">
	import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import { untrack } from 'svelte';
	import { setRemoteSettings } from '$lib/context';
	import WorkspaceScriptPermissionSettings from '../WorkspaceScriptPermissionSettings.svelte';

	let { settings, kind }: { settings: RemoteSettingsStore; kind: 'scripts' | 'cli' } = $props();
	setRemoteSettings(untrack(() => settings));
</script>

<WorkspaceScriptPermissionSettings {kind}>
	{#snippet legacyCategories()}<span>Legacy categories</span>{/snippet}
</WorkspaceScriptPermissionSettings>
