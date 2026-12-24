<script lang="ts">
	import { untrack } from 'svelte';
	import { setLocalSettings } from '$lib/context';
	import type { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
	import type { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
	import type { WorkflowSourceView } from '$lib/workflows/source/workflow-source-view.svelte.js';
	import WorkflowSourceEditor from '../WorkflowSourceEditor.svelte';

	let {
		view,
		host,
		settings,
		wrapNarrow = false,
	}: {
		view: WorkflowSourceView;
		host: CompositeRendererProvider;
		settings: LocalSettingsStore;
		wrapNarrow?: boolean;
	} = $props();
	setLocalSettings(untrack(() => settings));
</script>

<WorkflowSourceEditor {view} {host} label="Synthetic source" primary {wrapNarrow} />
