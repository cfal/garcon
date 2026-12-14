<script lang="ts">
	import type { WorkflowPreviewResponse } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';

	let { preview, previewCurrent, confirmBypass = $bindable(), lastSimulationDigest, noLivePreview }: {
		preview: WorkflowPreviewResponse;
		previewCurrent: boolean;
		confirmBypass: boolean;
		lastSimulationDigest?: string | null;
		noLivePreview?: boolean;
	} = $props();
</script>

{#if !previewCurrent}
	<p role="status" class="text-status-warning-foreground">{m.workflow_launch_preview_stale()}</p>
{/if}
<WorkflowPreviewSummary {preview} {lastSimulationDigest} />
{#if noLivePreview}
	<p role="status" class="text-status-warning-foreground">{m.workflow_launch_version_simulation_only()}</p>
{/if}
{#if preview.requiresBypassConfirmation}
	<label class="flex items-start gap-2 rounded border border-status-warning-border bg-status-warning p-2">
		<input type="checkbox" bind:checked={confirmBypass} disabled={!previewCurrent} />
		<span>{m.workflow_launch_confirm_bypass({ count: preview.budget.maxLaunches })}</span>
	</label>
{/if}
