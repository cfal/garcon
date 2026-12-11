<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { WorkflowPreviewResponse } from '$shared/workflow-types';
	import type { WorkflowRunSession } from '$lib/workflows/runs/workflow-run-session.svelte.js';
	import { isAbortError } from '$lib/utils/is-abort-error.js';
	import * as m from '$lib/paraglide/messages.js';
	import { operationKindLabel } from './workflow-labels.js';
	import WorkflowPreviewSummary from './WorkflowPreviewSummary.svelte';

	let {
		session,
		launchesUsed,
		maxLaunches,
		onclose,
	}: {
		session: WorkflowRunSession;
		launchesUsed: number;
		maxLaunches: number;
		onclose: () => void;
	} = $props();
	let total = $state(untrack(() => maxLaunches + 10));
	let preview = $state.raw<{ total: number; response: WorkflowPreviewResponse } | null>(null);
	let previewing = $state(false);
	let confirmBypass = $state(false);
	let error = $state<string | null>(null);
	const valid = $derived(Number.isSafeInteger(total) && total > maxLaunches);
	const current = $derived(preview !== null && preview.total === total);
	const busy = $derived(session.pendingAction === 'extend-budget');

	async function runPreview(): Promise<void> {
		if (!valid) return;
		previewing = true;
		error = null;
		confirmBypass = false;
		const requested = total;
		try {
			const response = await session.previewBudget(requested);
			preview = { total: requested, response };
		} catch (failure) {
			if (!isAbortError(failure)) error = failure instanceof Error ? failure.message : String(failure);
		} finally {
			previewing = false;
		}
	}

	async function extend(): Promise<void> {
		if (!preview || !current) return;
		const response = preview.response;
		const ok = await session.extendBudget(response, response.requiresBypassConfirmation && confirmBypass);
		if (ok) onclose();
	}
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open && !busy) onclose();
	}}
>
	<Dialog.Content class="max-h-[90vh] overflow-auto sm:max-w-3xl">
		<Dialog.Header>
			<Dialog.Title>{m.workflow_budget_title()}</Dialog.Title>
			<Dialog.Description>
				{m.workflow_budget_usage({ used: launchesUsed, max: maxLaunches })}
			</Dialog.Description>
		</Dialog.Header>
		<div class="space-y-3 text-xs">
			<label class="flex items-center gap-2">
				<span class="text-muted-foreground">{m.workflow_budget_new_total()}</span>
				<input class="workflow-input text-base w-24" type="number" min={maxLaunches + 1} step="1" bind:value={total} />
			</label>
			<button
				type="button"
				class="workflow-button"
				disabled={!valid || previewing}
				onclick={() => void runPreview()}
			>
				{previewing ? m.workflow_launch_previewing() : m.workflow_launch_preview()}
			</button>
			{#if preview}
				{#if !current}
					<p role="status" class="text-status-warning-foreground">{m.workflow_launch_preview_stale()}</p>
				{/if}
				<WorkflowPreviewSummary preview={preview.response} kindLabel={operationKindLabel} />
				{#if preview.response.requiresBypassConfirmation}
					<label class="flex items-start gap-2 rounded border border-status-warning-border bg-status-warning p-2">
						<input type="checkbox" bind:checked={confirmBypass} disabled={!current} />
						<span>{m.workflow_launch_confirm_bypass({ count: preview.response.budget.maxLaunches })}</span>
					</label>
				{/if}
			{/if}
			{#if error}<p role="alert" class="text-destructive">{error}</p>{/if}
			{#if session.actionError?.action === 'extend-budget'}
				<p role="alert" class="text-destructive">{session.actionError.message}</p>
			{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={busy} onclick={onclose}
				>{m.workflow_cancel()}</button
			>
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				disabled={!current ||
					busy ||
					(preview?.response.requiresBypassConfirmation === true && !confirmBypass)}
				onclick={() => void extend()}>{m.workflow_budget_extend()}</button
			>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
