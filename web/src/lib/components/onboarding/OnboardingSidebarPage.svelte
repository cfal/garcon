<script lang="ts">
	import { getLocalSettings } from '$lib/context';
	import SidebarDisplayFields from '../sidebar/SidebarDisplayFields.svelte';
	import { pickSidebarDisplayPreferences } from '$lib/sidebar/display/sidebar-display-options';
	const settings = getLocalSettings();
	const preferences = $derived(pickSidebarDisplayPreferences(settings));
</script>

<SidebarDisplayFields
	value={preferences}
	nestingPlacement="layout"
	onChange={(next) => settings.setSidebarDisplay(next)}
/>
