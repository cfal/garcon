<script lang="ts">
	import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
	import { getThemeProfile } from '$lib/theme/themes.js';
	import { setThemeRuntime } from '$lib/context';
	setThemeRuntime({ profile: getThemeProfile('phosphor-light') });
	import { onDestroy, untrack } from 'svelte';
	import {
		setAppShell,
		setLocalSettings,
		setPreambles,
		setSnippets,
		setTransientLayers,
	} from '$lib/context';
	import { AppShellStore } from '$lib/stores/app-shell.svelte';
	import { LocalSettingsStore } from '$lib/stores/local-settings.svelte';
	import type { SnippetsStore } from '$lib/snippets/snippets-store.svelte';
	import type { PreamblesStore } from '$lib/preambles/preambles-store.svelte';
	import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte';
	import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte';
	import ScheduledPromptField from '../../scheduled-prompts/ScheduledPromptText.svelte';

	let { snippets, preambles }: { snippets: SnippetsStore; preambles: PreamblesStore } = $props();
	const buffer = new WorkflowSourceBuffer('prompt.md', 'Before ');
	let form = $state({
		buffer,
		get prompt() {
			return buffer.content;
		},
		promptError: null,
		promptTransformPending: false,
		targetType: 'new-chat' as const,
		executionPolicy: 'conversation' as const,
		snippetContextKey: 'test',
		snippetContext: {
			type: 'scheduled-prompt' as const,
			target: { type: 'new-chat' as const, projectPath: '/repo', executorId: 'local' },
		},
	});
	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	const localSettings = new LocalSettingsStore();
	setAppShell(new AppShellStore());
	setLocalSettings(localSettings);
	setSnippets(untrack(() => snippets));
	setPreambles(untrack(() => preambles));
	setTransientLayers(transientLayers);
	onDestroy(() => localSettings.destroy());
</script>

<svelte:window onkeydowncapture={(event) => transientLayers.handleEscape(event)} />
<div inert={transientLayers.makesMainInert}>
	<ScheduledPromptField {form} autofocus={false} onSave={() => {}} />
</div>
<output data-testid="prompt-draft">{form.prompt}</output>
