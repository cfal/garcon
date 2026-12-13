<script lang="ts">
	import { untrack } from 'svelte';
	import type { WorkflowBundle } from '$shared/workflow-types';
	import { getWorkflowBundle } from '$lib/api/workflows.js';
	import { loadPinnedWorkflowBundle } from '$lib/workflows/definitions/workflow-definition-browser.svelte.js';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import type { WorkflowIntentRefusal } from '$lib/workflows/launch/workflow-intent-receipt.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowBundleDiff from './WorkflowBundleDiff.svelte';

	let { session, onclose }: { session: WorkflowDraftSession; onclose: () => void } = $props();
	const original = untrack(() => {
		session.publishReceipt.refresh();
		return session.publishReceipt.pending?.intent ?? null;
	});
	let name = $state(untrack(() => original?.name ?? session.displayName));
	let asNew = $state(
		untrack(() => session.published === null || (original !== null && original.expectedRevision === null)),
	);
	let error = $state<string | null>(null);
	let refusal = $state<WorkflowIntentRefusal | null>(null);
	const outcomeUnknown = $derived(session.publishReceipt.pending !== null);
	const recovery = $derived(session.publishRecovery(name.trim(), asNew));
	let showDiff = $state(false);
	let previous = $state.raw<WorkflowBundle | null>(null);
	let diffStatus = $state<'loading' | 'ready' | 'unavailable'>('loading');

	$effect(() => {
		if (!showDiff) return;
		previous = null;
		if (asNew) {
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
		void loadPinnedWorkflowBundle(getWorkflowBundle, digest, controller.signal).then((bundle) => {
			if (controller.signal.aborted) return;
			previous = bundle;
			diffStatus = 'ready';
		}).catch(() => {
			if (!controller.signal.aborted) diffStatus = 'unavailable';
		});
		return () => controller.abort();
	});

	async function publish(): Promise<void> {
		const trimmed = name.trim();
		if (session.publishing || !trimmed || !session.canLaunch || recovery === 'blocked') return;
		error = null;
		refusal = null;
		const result = await session.publish(trimmed, asNew);
		if (result.ok) onclose();
		else {
			error = result.message || null;
			refusal = result.refusal;
		}
	}

	function discardUnknown(): void {
		session.publishReceipt.discard();
		error = null;
		refusal = null;
	}
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open && !session.publishing) onclose();
	}}
>
	<Dialog.Content class="max-h-[90dvh] overflow-auto sm:max-w-2xl">
		<Dialog.Header>
			<Dialog.Title>{m.workflow_publish_title()}</Dialog.Title>
			<Dialog.Description>{m.workflow_publish_description()}</Dialog.Description>
		</Dialog.Header>
		<form
			class="space-y-3 text-xs"
			onsubmit={(event) => {
				event.preventDefault();
				void publish();
			}}
		>
			<label class="block">
				<span class="text-muted-foreground">{m.workflow_publish_name()}</span>
				<input class="workflow-input text-base mt-1 block w-full" bind:value={name} required />
			</label>
			{#if session.published}
				<label class="flex items-center gap-2">
					<input type="checkbox" bind:checked={asNew} />
					<span>{m.workflow_publish_as_new()}</span>
				</label>
				{#if !asNew}
					<p class="text-muted-foreground">
						{m.workflow_publish_next_revision({ revision: session.published.revision + 1 })}
					</p>
				{/if}
			{/if}
			<details bind:open={showDiff}>
				<summary class="cursor-pointer font-medium">{m.workflow_source_diff()}</summary>
				{#if showDiff}
					<div class="mt-2">
						{#if diffStatus === 'ready'}<WorkflowBundleDiff {previous} current={session.bundle} />
						{:else if diffStatus === 'unavailable'}<p role="status">{m.workflow_diff_unavailable()}</p>
						{:else}<p role="status">{m.workflow_loading()}</p>{/if}
					</div>
				{/if}
			</details>
			{#if outcomeUnknown}
				{@const detail = error ?? m.workflow_launch_previous_attempt()}
				<p
					role="alert"
					class="text-status-warning-foreground"
					data-workflow-publish-uncertain
					data-workflow-publish-recovery={recovery}
				>
					{recovery === 'retry'
						? m.workflow_publish_unknown_retry({ detail })
						: m.workflow_publish_unknown_blocked({ detail })}
				</p>
			{:else if error}
				<p role="alert" class="text-destructive">{error}</p>
			{/if}
			{#if refusal === 'unrecorded'}
				<p role="alert" class="text-destructive" data-workflow-publish-refused>{m.workflow_publish_unrecorded()}</p>
			{:else if refusal === 'stale'}
				<p role="status" data-workflow-publish-changed>{m.workflow_publish_changed()}</p>
			{/if}
			<Dialog.Footer>
				<button type="button" class="workflow-button" disabled={session.publishing} onclick={onclose}
					>{m.workflow_cancel()}</button
				>
				{#if outcomeUnknown && !session.publishing}
					<button
						type="button"
						class="workflow-button"
						onclick={discardUnknown}
						data-workflow-publish-discard>{m.workflow_publish_discard_unknown()}</button
					>
				{/if}
				<button
					type="submit"
					class="workflow-button workflow-button-primary"
					disabled={session.publishing || !name.trim() || !session.canLaunch || recovery === 'blocked'}
					data-workflow-publish-submit
				>
					{recovery === 'retry' ? m.workflow_publish_retry() : m.workflow_publish()}
				</button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
