<script lang="ts">
	import { untrack } from 'svelte';
	import { setAuth, setLocalSettings } from '$lib/context';
	import type { WorkspacePresentation } from '$lib/app/workspace-runtime.svelte.js';
	import type { AuthStore } from '$lib/stores/auth.svelte.js';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import WorkspaceBoot from '../WorkspaceBoot.svelte';

	let { auth, settings, ...presentation }: WorkspacePresentation & {
		auth: AuthStore;
		settings: LocalSettingsStore;
	} = $props();

	setAuth(untrack(() => auth));
	setLocalSettings(untrack(() => settings));
</script>

<WorkspaceBoot {...presentation} />
