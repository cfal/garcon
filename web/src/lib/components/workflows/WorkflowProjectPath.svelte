<script lang="ts">
	import type { WorkflowTarget } from '$shared/workflow-types';
	import { getAppShell, getExecutors, getRemoteSettings } from '$lib/context';
	import ProjectPathField from '$lib/components/project-paths/ProjectPathField.svelte';
	import NewChatPinnedPaths from '$lib/components/chat/new-chat/NewChatPinnedPaths.svelte';
	import {
		executorPinnedProjectPaths,
		togglePinnedProjectPathOptimistically,
	} from '$lib/project-paths/pinned-project-path-settings.js';
	import { isPinnedProjectPath } from '$lib/project-paths/project-pinned-paths.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		id,
		target,
		disabled,
		launchLayout,
		ontarget,
	}: {
		id: string;
		target: WorkflowTarget;
		disabled: boolean;
		launchLayout: boolean;
		ontarget: (target: WorkflowTarget) => void;
	} = $props();

	const shell = getAppShell();
	const executors = getExecutors();
	const settings = getRemoteSettings();
	const executorId = $derived(target.executorId);
	const basePath = $derived(
		executorId === 'local'
			? (settings.snapshot?.projectBasePath ?? '')
			: (executors.get(executorId)?.projectBasePath ?? ''),
	);
	const path = $derived(target.projectPath.trim());
	const pins = $derived(executorPinnedProjectPaths(settings.snapshot, executorId));
	let pinError = $state(false);
	let saving = $state(false);
	let browsing = $state(false);
	let input = $state<HTMLInputElement | null>(null);
	const locked = $derived(disabled || saving);
	const canBrowse = $derived(!locked && !!basePath && executors.filesAvailable(executorId));

	function select(projectPath: string, destination = executorId) {
		if (locked) return;
		ontarget(destination === executorId
			? { ...target, projectPath }
			: { executorId: destination, projectPath, agentId: '' });
	}

	const form = {
		get executorId() {
			return executorId;
		},
		get projectPath() {
			return target.projectPath;
		},
		get pinnedProjectPaths() {
			return pins;
		},
		get isUpdatingPinnedPath() {
			return locked;
		},
		selectPinnedPath(destination: string, projectPath: string) {
			browsing = false;
			select(projectPath, destination);
		},
	};

	async function togglePin() {
		if (locked || !path || !executors.isReady(executorId)) return;
		browsing = false;
		pinError = false;
		saving = true;
		try {
			await togglePinnedProjectPathOptimistically(settings, path, { executorId });
		} catch {
			pinError = true;
		} finally {
			saving = false;
		}
	}
</script>

<ProjectPathField
	{id}
	data-workflow-launch-folder={launchLayout || undefined}
	required={launchLayout}
	{disabled}
	readonly={saving}
	bind:ref={input}
	bind:value={() => target.projectPath, select}
	placeholder={basePath}
	pin={{
		isPinned: isPinnedProjectPath(pins, path),
		disabled: locked || !path || !executors.isReady(executorId),
		loading: saving,
		onToggle: togglePin,
	}}
	browser={{
		open: browsing && canBrowse,
		executorId,
		executorContextKey: executors.pathContextKey(executorId),
		currentPath:
			path || (executorId === 'local' && settings.snapshot?.paths.browseStartPath) || basePath,
		basePath,
		isMobile: shell.isMobile,
		onSelect: (value) => {
			if (canBrowse) select(value);
		},
		onClose: () => (browsing = false),
		button: {
			label: m.sidebar_project_path_browse(),
			disabled: !canBrowse,
			onclick: () => (browsing = !browsing),
		},
	}}
/>
{#if pinError}<p role="alert" class="text-xs text-destructive">{m.workflow_pin_failed()}</p>{/if}
<NewChatPinnedPaths {form} onPathSelected={() => input?.focus({ preventScroll: true })} />
