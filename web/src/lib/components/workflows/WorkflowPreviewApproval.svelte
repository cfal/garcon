<script lang="ts">
	import type { WorkflowPreviewResponse } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';

	let { preview, previewCurrent, lastSimulationDigest, noLivePreview }: {
		preview: WorkflowPreviewResponse;
		previewCurrent: boolean;
		lastSimulationDigest?: string | null;
		noLivePreview?: boolean;
	} = $props();
</script>

{#if previewCurrent}
	<WorkflowPreviewSummary {preview} {lastSimulationDigest} />
	{#if !preview.diagnostics.some((item) => item.severity === 'error')}
		{#if noLivePreview}
			<p role="status" class="text-muted-foreground">{m.workflow_launch_version_simulation_only()}</p>
		{:else if preview.requiresBypassConfirmation}
			<p class="text-xs text-muted-foreground" data-workflow-bypass-context>{m.workflow_provider_bypass_notice()}</p>
		{/if}
	{/if}
{/if}
