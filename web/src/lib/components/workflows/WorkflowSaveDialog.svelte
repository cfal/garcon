<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { WorkflowBundle, WorkflowDefinition } from '$shared/workflow-types';
	import { getWorkflowBundle, getWorkflowDefinition } from '$lib/api/workflows.js';
	import { getWorkflowWorkspace } from '$lib/context';
	import { loadPinnedWorkflowBundle } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import type { WorkflowIntentRefusal } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowBundleDiff from './WorkflowBundleDiff.svelte';

	let {
		action,
		defaultsEditor,
		session,
		asCopy: initialAsCopy = false,
		onclose,
		onsaved,
	}: {
		action?: 'import' | 'duplicate' | 'defaults';
		defaultsEditor?: import('svelte').Snippet;
		session: WorkflowDraftSession;
		asCopy?: boolean;
		onclose: () => void;
		onsaved: (definition: WorkflowDefinition, current: boolean) => void;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const original = untrack(() => {
		session.publishReceipt.refresh();
		return session.publishReceipt.pending?.intent ?? null;
	});
	let name = $state(untrack(() => original?.name ?? session.title));
	let asCopy = $state(
		untrack(
			() =>
				initialAsCopy ||
				session.published === null ||
				(original !== null && original.expectedRevision === null),
		),
	);
	let error = $state<string | null>(null);
	let refusal = $state<WorkflowIntentRefusal | null>(null);
	let conflict = $state(false);
	let showDiff = $state(false);
	let previous = $state.raw<WorkflowBundle | null>(null);
	let diffStatus = $state<'loading' | 'ready' | 'unavailable'>('loading');
	let latest = $state.raw<{ definition: WorkflowDefinition; bundle: WorkflowBundle } | null>(null);
	let latestStatus = $state<'idle' | 'loading' | 'ready' | 'unavailable'>('idle');
	let latestController: AbortController | null = null;
	let disposed = false;
	const outcomeUnknown = $derived(session.publishReceipt.pending !== null);
	const recovery = $derived(session.publishRecovery(name.trim(), asCopy));
	const conflictActive = $derived(conflict && !asCopy);
	const actionLabel = $derived(
		action === 'duplicate'
			? m.workflow_library_duplicate()
			: action === 'import'
				? m.workflow_library_action_import()
				: null,
	);
	const scope = $derived.by(() => {
		if (!session.published) return m.workflow_save_dialog_first_save();
		if (asCopy) return m.workflow_save_dialog_copy_scope();
		return m.workflow_save_dialog_update_scope();
	});

	onMount(() => () => {
		disposed = true;
		latestController?.abort();
	});

	$effect(() => {
		if (!showDiff) return;
		previous = null;
		if (asCopy) {
			diffStatus = 'ready';
			return;
		}
		const digest = session.published?.bundleDigest;
		if (!digest) {
			diffStatus = 'unavailable';
			return;
		}
		diffStatus = 'loading';
		const controller = new AbortController();
		void loadPinnedWorkflowBundle(getWorkflowBundle, digest, controller.signal)
			.then((bundle) => {
				if (controller.signal.aborted) return;
				previous = bundle;
				diffStatus = 'ready';
			})
			.catch(() => {
				if (!controller.signal.aborted) diffStatus = 'unavailable';
			});
		return () => controller.abort();
	});

	function stillCurrent(epoch: number, target: WorkflowDraftSession): boolean {
		return (
			!disposed &&
			session === target &&
			workflows.ownerReady &&
			workflows.ownerEpoch === epoch &&
			workflows.draft(target.id) === target
		);
	}

	async function reloadLatest(): Promise<void> {
		const published = session.published;
		if (!published || !workflows.ownerReady || session.publishing) return;
		const target = session;
		const epoch = workflows.ownerEpoch;
		latestController?.abort();
		const controller = new AbortController();
		latestController = controller;
		latest = null;
		latestStatus = 'loading';
		try {
			const response = await getWorkflowDefinition(
				published.definitionId,
				undefined,
				controller.signal,
			);
			if (controller.signal.aborted || !stillCurrent(epoch, target)) return;
			const definition = response.definition;
			if (definition.definitionId !== published.definitionId) {
				latestStatus = 'unavailable';
				return;
			}
			const bundle = await loadPinnedWorkflowBundle(
				getWorkflowBundle,
				definition.bundleDigest,
				controller.signal,
			);
			if (controller.signal.aborted || !stillCurrent(epoch, target)) return;
			latest = { definition, bundle };
			latestStatus = 'ready';
		} catch {
			if (controller.signal.aborted || !stillCurrent(epoch, target)) return;
			latestStatus = 'unavailable';
		} finally {
			if (latestController === controller) latestController = null;
		}
	}

	async function saveWith(copy: boolean): Promise<void> {
		const trimmed = name.trim();
		if (
			session.publishing ||
			!trimmed ||
			!session.canSave ||
			session.publishRecovery(trimmed, copy) === 'blocked' ||
			(conflict && !copy)
		) {
			return;
		}
		const target = session;
		if (!workflows.ownerReady) return;
		const epoch = workflows.ownerEpoch;
		error = null;
		refusal = null;
		conflict = false;
		const result = await target.saveDefinition(trimmed, copy);
		if (!stillCurrent(epoch, target)) return;
		if (result.ok) {
			onsaved(result.definition, result.current);
			onclose();
			return;
		}
		error = result.message || null;
		refusal = result.refusal;
		if (result.conflict === true) {
			conflict = true;
			latestController?.abort();
			latestController = null;
			latest = null;
			latestStatus = 'idle';
		}
	}

	function submit(): Promise<void> {
		return saveWith(asCopy);
	}

	function saveAsCopy(): Promise<void> {
		asCopy = true;
		return saveWith(true);
	}

	function discardUnknown(): void {
		session.publishReceipt.discard();
		error = null;
		refusal = null;
	}
</script>

<Dialog.Root
	open
	requestClose={() => {
		if (!session.publishing) onclose();
	}}
>
	<Dialog.Content class="max-h-[calc(var(--app-height,100dvh)*0.9)] overflow-auto sm:max-w-2xl">
		<Dialog.Header>
			<Dialog.Title>{actionLabel ?? m.workflow_save_dialog_title()}</Dialog.Title>
			<Dialog.Description
				>{action === 'duplicate'
					? m.workflow_library_duplicate_scope()
					: action === 'import'
						? m.workflow_library_import_scope()
						: m.workflow_save_dialog_description()}</Dialog.Description
			>
		</Dialog.Header>
		<form
			class="space-y-3 text-xs"
			onsubmit={(event) => {
				event.preventDefault();
				void submit();
			}}
		>
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_save_dialog_name()}</span>
				<input
					class="workflow-input text-base mt-1 block w-full"
					bind:value={name}
					disabled={session.publishing}
					required
				/>
			</label>
			{@render defaultsEditor?.()}
			{#if !name.trim()}
				<p class="text-muted-foreground" data-workflow-save-name-required>
					{m.workflow_save_dialog_name_required()}
				</p>
			{/if}
			{#if action && session.validation.status === 'pending'}
				<p role="status">{m.workflow_validation_checking()}</p>
			{:else if action && session.validation.error}
				<p role="alert">{session.validation.error}</p>
				<button class="workflow-button" type="button" onclick={() => session.checkNow()}
					>{m.workflow_retry()}</button
				>
			{:else if action && session.validation.errorCount}
				{#each session.validation.diagnostics.filter((d) => d.severity === 'error') as diagnostic (diagnostic)}
					<p role="alert">{diagnostic.message}</p>
				{/each}
			{/if}
			{#if session.published}
				<label class="flex items-center gap-2">
					<input
						type="checkbox"
						bind:checked={asCopy}
						disabled={session.publishing}
						data-workflow-save-copy
					/>
					<span>{m.workflow_save_dialog_as_copy()}</span>
				</label>
			{/if}
			<p class="text-muted-foreground" data-workflow-save-scope>{scope}</p>
			<details bind:open={showDiff}>
				<summary class="cursor-pointer font-medium">{m.workflow_source_diff()}</summary>
				{#if showDiff}
					<div class="mt-2">
						{#if diffStatus === 'ready'}<WorkflowBundleDiff {previous} current={session.bundle} />
						{:else if diffStatus === 'unavailable'}<p role="status">
								{m.workflow_diff_unavailable()}
							</p>
						{:else}<p role="status">{m.workflow_loading()}</p>{/if}
					</div>
				{/if}
			</details>
			{#if conflictActive}
				<section class="space-y-2 rounded border border-border p-2" data-workflow-save-conflict>
					<p role="alert" class="text-status-warning-foreground">
						{m.workflow_save_dialog_conflict()}
					</p>
					<div class="flex flex-wrap gap-2">
						<button
							type="button"
							class="workflow-button"
							disabled={session.publishing || latestStatus === 'loading'}
							onclick={() => void reloadLatest()}
							data-workflow-save-reload-latest
						>
							{latestStatus === 'loading'
								? m.workflow_save_dialog_reloading_latest()
								: m.workflow_save_dialog_reload_latest()}
						</button>
						<button
							type="button"
							class="workflow-button workflow-button-primary"
							disabled={session.publishing || !name.trim() || !session.canSave}
							onclick={() => void saveAsCopy()}
							data-workflow-save-as-copy
						>
							{m.workflow_save_dialog_save_as_copy()}
						</button>
					</div>
					{#if latestStatus === 'ready' && latest}
						<div class="space-y-2" data-workflow-save-latest>
							<h3 class="font-medium">{m.workflow_save_dialog_latest_heading()}</h3>
							<p class="text-muted-foreground">{m.workflow_save_dialog_latest_kept()}</p>
							<WorkflowBundleDiff previous={latest.bundle} current={session.bundle} />
						</div>
					{:else if latestStatus === 'unavailable'}
						<p role="alert" class="text-destructive" data-workflow-save-latest-unavailable>
							{m.workflow_save_dialog_latest_unavailable()}
						</p>
					{/if}
				</section>
			{/if}
			{#if outcomeUnknown}
				{@const detail = error ?? m.workflow_save_dialog_previous_attempt()}
				<p
					role="alert"
					class="text-status-warning-foreground"
					data-workflow-save-uncertain
					data-workflow-save-recovery={recovery}
				>
					{recovery === 'retry'
						? m.workflow_save_dialog_unknown_retry({ detail })
						: m.workflow_save_dialog_unknown_blocked({ detail })}
				</p>
			{:else if error && !conflict}
				<p role="alert" class="text-destructive">{error}</p>
			{/if}
			{#if refusal === 'unrecorded'}
				<p role="alert" class="text-destructive" data-workflow-save-refused>
					{m.workflow_save_dialog_unrecorded()}
				</p>
			{:else if refusal === 'stale'}
				<p role="status" data-workflow-save-changed>{m.workflow_save_dialog_changed()}</p>
			{/if}
			<Dialog.Footer>
				<button
					type="button"
					class="workflow-button"
					disabled={session.publishing}
					onclick={onclose}>{m.workflow_cancel()}</button
				>
				{#if outcomeUnknown && !session.publishing}
					<button
						type="button"
						class="workflow-button"
						onclick={discardUnknown}
						data-workflow-save-discard>{m.workflow_save_dialog_discard_unknown()}</button
					>
				{/if}
				<button
					type="submit"
					class="workflow-button workflow-button-primary"
					disabled={session.publishing ||
						!name.trim() ||
						!session.canSave ||
						recovery === 'blocked' ||
						conflictActive}
					data-workflow-save-submit
				>
					{recovery === 'retry'
						? m.workflow_save_dialog_retry()
						: (actionLabel ?? m.workflow_save_dialog_save())}
				</button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
