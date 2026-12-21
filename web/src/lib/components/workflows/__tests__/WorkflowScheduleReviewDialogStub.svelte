<script lang="ts">
	import type { WorkflowPreparedRevision } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';

	let {
		prepared,
		scheduleId,
		onclose,
		onviewschedules,
	}: {
		prepared: WorkflowPreparedRevision;
		scheduleId?: string;
		onclose: () => void;
		onviewschedules: (id?: string) => void;
	} = $props();
</script>

<div
	data-slot="schedule-dialog-stub"
	data-definition-id={prepared.revision.definitionId}
	data-revision={prepared.revision.revision}
	data-bundle-digest={prepared.revision.bundleDigest}
	data-program-name={prepared.program?.name ?? ''}
	data-schedule-id={scheduleId ?? ''}
>
	<button type="button" onclick={onclose}>Close review stub</button>
	<button type="button" onclick={() => onviewschedules(scheduleId)}>View schedules stub</button>
</div>
