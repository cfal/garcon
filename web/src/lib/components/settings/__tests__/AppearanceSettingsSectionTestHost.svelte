<script lang="ts">
	import { setLocalSettings, setThemeRuntime } from '$lib/context';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import { getThemeProfile } from '$lib/theme/themes.js';
	import AppearanceSettingsSection from '../AppearanceSettingsSection.svelte';
	import { untrack } from 'svelte';

	let {
		localSettings,
		onConfigureSidebar,
	}: { localSettings: LocalSettingsStore; onConfigureSidebar: () => void } = $props();
	setLocalSettings(untrack(() => localSettings));
	setThemeRuntime({ profile: getThemeProfile('phosphor-light') });
</script>

<AppearanceSettingsSection {onConfigureSidebar} />
