<script lang="ts">
	import { untrack } from 'svelte';
	import { useWorkspaceRuntime } from '$lib/app/workspace-runtime.svelte.js';
	import type { WorkspaceEnvironment } from '$lib/app/workspace-runtime.js';
	import type { AuthStore } from '$lib/stores/auth.svelte.js';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';

	let { auth, localSettings, env, visible }: {
		auth: AuthStore;
		localSettings: LocalSettingsStore;
		env: WorkspaceEnvironment;
		visible: boolean;
	} = $props();

	untrack(() => useWorkspaceRuntime(auth, localSettings, () => ({
		visible,
		editorPresentation: null,
		terminalPresentation: null,
	}), env));
</script>
