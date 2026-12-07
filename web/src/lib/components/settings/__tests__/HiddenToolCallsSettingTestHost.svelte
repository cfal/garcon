<script lang="ts">
	import HiddenToolCallsSetting from '../HiddenToolCallsSetting.svelte';
	import { setLocalSettings } from '$lib/context';
	import { getTestLocalSettingsStore } from './local-settings-test-context';

	setLocalSettings(getTestLocalSettingsStore());
</script>

<HiddenToolCallsSetting />
