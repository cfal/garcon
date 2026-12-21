<script lang="ts">
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import WorkflowScheduleCreateDialog from './WorkflowScheduleCreateDialog.svelte';
	import WorkflowScheduleUpdateDialog from './WorkflowScheduleUpdateDialog.svelte';

	let { prepared, onclose, onviewschedules, scheduleId }: {
		prepared: WorkflowPreparedRevision;
		onclose: () => void;
		onviewschedules: (scheduleId?: string) => void;
		scheduleId?: string;
	} = $props();
</script>

{#if scheduleId}
	<WorkflowScheduleUpdateDialog {prepared} {onclose} {onviewschedules} {scheduleId} />
{:else}
	<WorkflowScheduleCreateDialog {prepared} {onclose} {onviewschedules} />
{/if}
