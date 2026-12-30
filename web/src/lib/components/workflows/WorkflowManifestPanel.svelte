<script lang="ts">
	import Camera from '@lucide/svelte/icons/camera';
	import { getExecutors } from '$lib/context';
	import type {
		WorkflowManifestPathProblem,
		WorkflowManifestState,
	} from '$lib/workflows/manifest/workflow-manifest.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { formatLocale } from '$lib/utils/format-locale';

	let {
		manifest,
		onOpenFile,
	}: {
		manifest: WorkflowManifestState;
		onOpenFile: (path: string) => void;
	} = $props();
	const executors = getExecutors();
	let helperPath = $state('');
	let helperProblem = $state<WorkflowManifestPathProblem | null>(null);
	const unsaved = $derived(manifest.unsavedPaths());
	const changed = $derived(new Set(manifest.changedSinceCapture));
	const capturedFiles = $derived(
		new Map((manifest.captured?.files ?? []).map((file) => [file.path, file])),
	);
	const failureText = $derived.by(() => {
		const failure = manifest.failure;
		if (!failure) return null;
		if (failure.kind === 'buffer') {
			switch (failure.reason) {
				case 'loading':
					return m.workflow_capture_buffer_loading({ path: failure.path });
				case 'ambiguous':
					return m.workflow_capture_buffer_ambiguous({ path: failure.path });
				case 'no-baseline':
					return m.workflow_capture_buffer_no_baseline({ path: failure.path });
			}
		}
		switch (failure.code) {
			case 'FILE_REVISION_CONFLICT':
			case 'FILE_CHANGED_DURING_READ':
				return m.workflow_capture_conflict({ detail: failure.message });
			case 'WORKFLOW_CAPTURE_BUFFER_MISMATCH':
				return m.workflow_capture_buffer_mismatch({ detail: failure.message });
			case 'FILE_NOT_FOUND':
				return m.workflow_capture_missing({ detail: failure.message });
			default:
				return failure.message;
		}
	});

	function addHelper(event: SubmitEvent): void {
		event.preventDefault();
		helperProblem = manifest.addHelper(helperPath);
		if (!helperProblem) helperPath = '';
	}

	function problemText(problem: WorkflowManifestPathProblem): string {
		switch (problem) {
			case 'invalid':
				return m.workflow_manifest_invalid_path();
			case 'duplicate':
				return m.workflow_manifest_duplicate_path();
			case 'limit':
				return m.workflow_manifest_limit();
		}
	}
</script>

<section class="flex h-full min-h-0 flex-col overflow-auto text-xs" aria-label={m.workflow_manifest_title()} data-workflow-manifest>
	<div class="border-b border-border px-3 py-2">
		<h3 class="font-semibold">{m.workflow_manifest_title()}</h3>
		<p class="text-muted-foreground">
			{m.workflow_manifest_location({
				executor: executors.label(manifest.executorId),
				folder: manifest.rootPath ?? manifest.projectPath,
			})}
		</p>
		<p class="mt-1 text-muted-foreground">{m.workflow_manifest_description()}</p>
	</div>
	<ul class="divide-y divide-border">
		{#each manifest.paths as path (path)}
			{@const captured = capturedFiles.get(path)}
			<li class="flex flex-wrap items-center gap-2 px-3 py-1.5" data-workflow-manifest-file={path}>
				<span class="min-w-0 flex-1 truncate font-mono">{path}</span>
				{#if path === manifest.entry}<span class="workflow-badge">{m.workflow_manifest_entry()}</span>{/if}
				{#if unsaved.has(path)}<span class="workflow-badge">{m.workflow_manifest_unsaved()}</span>{/if}
				{#if changed.has(path)}<span class="workflow-badge">{m.workflow_manifest_changed()}</span>{/if}
				{#if captured}
					<span class="text-muted-foreground">
						{captured.origin === 'buffer'
							? m.workflow_manifest_from_buffer()
							: m.workflow_manifest_from_disk()}
					</span>
				{/if}
				<button type="button" class="workflow-button" onclick={() => onOpenFile(path)}
					>{m.workflow_manifest_open()}</button
				>
				{#if path !== manifest.entry}
					<button type="button" class="workflow-button" onclick={() => manifest.removeHelper(path)}
						>{m.workflow_fixture_remove()}</button
					>
				{/if}
			</li>
		{/each}
	</ul>
	<form class="flex flex-wrap items-center gap-2 border-t border-border px-3 py-2" onsubmit={addHelper}>
		<label class="flex min-w-0 flex-1 items-center gap-2">
			<span class="shrink-0 text-muted-foreground">{m.workflow_manifest_add_label()}</span>
			<input
				class="workflow-input min-w-0 flex-1 font-mono"
				placeholder={m.workflow_manifest_helper_placeholder()}
				bind:value={helperPath}
				aria-invalid={helperProblem !== null}
			/>
		</label>
		<button type="submit" class="workflow-button" disabled={!helperPath.trim()}
			>{m.workflow_manifest_add()}</button
		>
		{#if helperProblem}<p role="alert" class="basis-full text-destructive">{problemText(helperProblem)}</p>{/if}
	</form>
	<div class="flex flex-wrap items-center gap-2 border-t border-border px-3 py-2">
		<button
			type="button"
			class="workflow-button workflow-button-primary"
			disabled={manifest.capturing}
			onclick={() => void manifest.capture()}
			data-workflow-capture
		>
			<Camera class="h-3.5 w-3.5" aria-hidden="true" />
			{manifest.capturing ? m.workflow_capture_running() : m.workflow_capture()}
		</button>
		<span class="min-w-0 flex-1" role="status" data-workflow-capture-status>
			{#if manifest.captured}
				{m.workflow_capture_summary({
					digest: manifest.captured.bundleDigest.slice(0, 19),
					time: new Date(manifest.captured.capturedAt).toLocaleTimeString(formatLocale()),
				})}
				{#if manifest.stale}
					<span class="ml-1 workflow-badge">{m.workflow_capture_stale()}</span>
				{/if}
			{:else}
				{m.workflow_capture_none()}
			{/if}
		</span>
	</div>
	{#if failureText}
		<p role="alert" class="border-t border-border px-3 py-2 text-destructive" data-workflow-capture-error>
			{failureText}
		</p>
	{/if}
</section>
