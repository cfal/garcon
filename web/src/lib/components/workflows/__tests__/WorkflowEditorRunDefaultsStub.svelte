<script lang="ts">
	import type { ComponentProps } from 'svelte';
	import type RunDefaults from '../WorkflowRunDefaults.svelte';
	import type { WorkflowRunDefaults } from '$shared/workflow-types';

	type Props = ComponentProps<typeof RunDefaults>;
	let { defaults, executorId, onchange }: Pick<Props, 'defaults' | 'executorId' | 'onchange'> =
		$props();

	function change(): void {
		const next: WorkflowRunDefaults = { permissionMode: 'acceptEdits' };
		onchange(next);
	}
</script>

<button
	type="button"
	data-workflow-run-defaults-stub
	data-executor={executorId}
	data-defaults={JSON.stringify(defaults ?? null)}
	onclick={change}
>
	Run defaults
</button>
