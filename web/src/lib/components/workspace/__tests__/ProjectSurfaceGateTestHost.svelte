<script lang="ts">
	import { onDestroy } from 'svelte';
	import ProjectSurfaceGate from '../ProjectSurfaceGate.svelte';
	import { setProjectResolution } from '$lib/context';
	import { ProjectResolutionStore } from '$lib/project-paths/project-resolution-store.svelte.js';
	import type { WorkspaceProjectState } from '$lib/workspace/workspace-context.svelte.js';
	import type { ExecutorServiceNotice } from '$lib/executors/executor-service-notice.js';
	import type { ProjectTarget } from '$shared/project-resolution';

	let {
		projectState,
		retainedProjectPath,
		retainedEffectiveProjectKey,
		retainedExecutorId,
		target = null,
		serviceNotice = null,
		onChooseFolder,
		fetchResolution,
	}: {
		projectState: WorkspaceProjectState;
		retainedProjectPath: string | null;
		retainedEffectiveProjectKey: string | null;
		retainedExecutorId?: string;
		target?: ProjectTarget | null;
		serviceNotice?: ExecutorServiceNotice | null;
		onChooseFolder?: () => void;
		fetchResolution?: ConstructorParameters<typeof ProjectResolutionStore>[0];
	} = $props();

	const projectResolution = new ProjectResolutionStore(
		(target, signal) =>
			fetchResolution?.(target, signal) ??
			Promise.reject(new Error('No project resolver configured')),
	);
	setProjectResolution(projectResolution);
	onDestroy(() => projectResolution.destroy());
</script>

<ProjectSurfaceGate
	{projectState}
	{retainedProjectPath}
	{retainedEffectiveProjectKey}
	{retainedExecutorId}
	{target}
	{serviceNotice}
	{onChooseFolder}
>
	<button type="button">Project action</button>
</ProjectSurfaceGate>
