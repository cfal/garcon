<script lang="ts">
	import { untrack } from 'svelte';
	import { createWorkspaceRuntime } from '$lib/app/workspace-runtime.svelte.js';
	import type { AuthStore } from '$lib/stores/auth.svelte.js';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';

	let { auth, localSettings, visible }: {
		auth: AuthStore;
		localSettings: LocalSettingsStore;
		visible: boolean;
	} = $props();

	untrack(() => createWorkspaceRuntime(auth, localSettings, () => ({
		visible,
		editorPresentation: null,
		terminalPresentation: null,
	})));
</script>
