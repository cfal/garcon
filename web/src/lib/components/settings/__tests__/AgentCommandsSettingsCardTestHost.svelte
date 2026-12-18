<script lang="ts">
	import { untrack } from 'svelte';
	import { setRemoteSettings } from '$lib/context';
	import type { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte';
	import type { WorkspaceScriptPolicySnapshot } from '$shared/script-permissions';
	import type { AgentCommandSettingKey } from '$shared/settings';
	import AgentCommandsSettingsCard from '../AgentCommandsSettingsCard.svelte';

	let {
		settings,
		snapshot,
		disabled = false,
		onFeature,
		onEnabled,
	}: {
		settings: RemoteSettingsStore;
		snapshot: WorkspaceScriptPolicySnapshot;
		disabled?: boolean;
		onFeature: (
			base: WorkspaceScriptPolicySnapshot,
			key: AgentCommandSettingKey,
			enabled: boolean,
		) => Promise<void>;
		onEnabled: (base: WorkspaceScriptPolicySnapshot, enabled: boolean) => Promise<void>;
	} = $props();

	setRemoteSettings(untrack(() => settings));
</script>

<AgentCommandsSettingsCard {snapshot} {disabled} {onFeature} {onEnabled} />
