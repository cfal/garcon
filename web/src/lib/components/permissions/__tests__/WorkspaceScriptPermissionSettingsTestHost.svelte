<script lang="ts">
	import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import { untrack } from 'svelte';
	import { setRemoteSettings } from '$lib/context';
	import AgentCommandsSettingsCard from '../../settings/AgentCommandsSettingsCard.svelte';
	import WorkspaceScriptPermissionSettings from '../WorkspaceScriptPermissionSettings.svelte';

	let { settings, kind }: { settings: RemoteSettingsStore; kind: 'scripts' | 'cli' } = $props();
	setRemoteSettings(untrack(() => settings));
</script>

{#if kind === 'scripts'}
	<AgentCommandsSettingsCard />
{:else}
	<WorkspaceScriptPermissionSettings {kind} />
{/if}
