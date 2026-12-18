<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import ExecutorServiceNotice from '$lib/components/workspace/ExecutorServiceNotice.svelte';
	import { isWorkflowEntryPath, isWorkflowRelativePath } from '$shared/workflow-capture';
	import { WORKFLOW_MAX_BUNDLE_FILES } from '$shared/workflow-types';
	import { getExecutors, getWorkspaceContext } from '$lib/context';
	import { resolveExecutorServiceNotice } from '$lib/executors/executor-service-notice.js';
	import { hasCaseFoldedDuplicate } from '$lib/workflows/manifest/workflow-manifest.svelte.js';
	import * as m from '$lib/paraglide/messages.js';

	let {
		oncreate,
		onclose,
	}: {
		oncreate: (manifest: {
			executorId: string;
			projectPath: string;
			entry: string;
			helpers: string[];
		}) => void;
		onclose: () => void;
	} = $props();
	const executors = getExecutors();
	const workspaceContext = getWorkspaceContext();
	const initial = untrack(() => workspaceContext.current);
	let executorId = $state(initial?.executorId ?? 'local');
	let projectPath = $state(initial?.projectPath ?? '');
	let entry = $state('');
	let helpersText = $state('');
	let error = $state<string | null>(null);
	const executorNotice = $derived(resolveExecutorServiceNotice(executors, executorId, 'files'));

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		error = null;
		if (resolveExecutorServiceNotice(executors, executorId, 'files') !== null) {
			error = m.workflow_library_action_from_files_unavailable();
			return;
		}
		const entryPath = entry.trim();
		const helpers = helpersText
			.split('\n')
			.map((line) => line.trim())
			.filter(Boolean);
		if (!projectPath.trim()) {
			error = m.workflow_from_files_folder_required();
			return;
		}
		if (!isWorkflowEntryPath(entryPath)) {
			error = m.workflow_invalid_entry();
			return;
		}
		const invalid = helpers.find((path) => !isWorkflowRelativePath(path));
		if (invalid !== undefined) {
			error = m.workflow_manifest_invalid_path();
			return;
		}
		if (hasCaseFoldedDuplicate([entryPath, ...helpers])) {
			error = m.workflow_manifest_duplicate_path();
			return;
		}
		if (helpers.length + 1 > WORKFLOW_MAX_BUNDLE_FILES) {
			error = m.workflow_manifest_limit();
			return;
		}
		oncreate({ executorId, projectPath: projectPath.trim(), entry: entryPath, helpers });
	}
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open) onclose();
	}}
>
	<Dialog.Content class="sm:max-w-lg">
		<Dialog.Header>
			<Dialog.Title>{m.workflow_from_files_title()}</Dialog.Title>
			<Dialog.Description>{m.workflow_from_files_description()}</Dialog.Description>
		</Dialog.Header>
		<form class="space-y-3 text-xs" onsubmit={submit} data-workflow-from-files>
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_launch_executor()}</span>
				<select class="workflow-input text-base mt-1 block w-full" bind:value={executorId}>
					{#if !executors.executors.some((executor) => executor.id === executorId)}
						<option value={executorId} disabled>{executorId}</option>
					{/if}
					{#each executors.executors as executor (executor.id)}
						<option value={executor.id}>{executor.label}</option>
					{/each}
				</select>
			</label>
			{#if executorNotice}<ExecutorServiceNotice notice={executorNotice} />{/if}
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_launch_folder()}</span>
				<input class="workflow-input text-base mt-1 block w-full" bind:value={projectPath} required />
			</label>
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_from_files_entry()}</span>
				<input
					class="workflow-input text-base mt-1 block w-full font-mono"
					placeholder="workflows/review.py"
					bind:value={entry}
					required
				/>
			</label>
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_from_files_helpers()}</span>
				<textarea class="workflow-input text-base mt-1 block min-h-16 w-full font-mono" bind:value={helpersText}
				></textarea>
			</label>
			{#if error}<p role="alert" class="text-destructive">{error}</p>{/if}
			<Dialog.Footer>
				<button type="button" class="workflow-button" onclick={onclose}>{m.workflow_cancel()}</button>
				<button type="submit" class="workflow-button workflow-button-primary" disabled={!entry.trim() || executorNotice !== null}
					>{m.workflow_from_files_create()}</button
				>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
