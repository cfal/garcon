<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { WorkflowBudgetExtension } from '$lib/workflows/runs/workflow-budget-extension.svelte.js';
	import type { WorkflowRunSession } from '$lib/workflows/runs/workflow-run-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { operationKindLabel, runActionErrorText } from './workflow-labels.js';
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
	const extension = new WorkflowBudgetExtension(untrack(() => session));
	const preview = $derived(extension.preview?.response ?? null);
	const busy = $derived(session.pendingAction === 'extend-budget');

	$effect(() => () => extension.cancel());

	function submitPreview(event: SubmitEvent): void {
		event.preventDefault();
		void extension.runPreview();
	}

	async function extend(): Promise<void> {
		if (await extension.extend()) onclose();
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
			<form class="flex flex-wrap items-center gap-2" onsubmit={submitPreview}>
				<label class="flex items-center gap-2">
					<span class="text-muted-foreground">{m.workflow_budget_new_total()}</span>
					<input
						class="workflow-input text-base w-24"
						type="number"
						min={maxLaunches + 1}
						step="1"
						bind:value={extension.total}
					/>
				</label>
				<button type="submit" class="workflow-button" disabled={!extension.canPreview}>
					{extension.previewing ? m.workflow_launch_previewing() : m.workflow_launch_preview()}
				</button>
			</form>
			{#if preview}
				{#if !extension.previewCurrent}
					<p role="status" class="text-status-warning-foreground">{m.workflow_launch_preview_stale()}</p>
				{/if}
				<WorkflowPreviewSummary {preview} kindLabel={operationKindLabel} />
				{#if preview.requiresBypassConfirmation}
					<label class="flex items-start gap-2 rounded border border-status-warning-border bg-status-warning p-2">
						<input type="checkbox" bind:checked={extension.confirmBypass} disabled={!extension.previewCurrent} />
						<span>{m.workflow_launch_confirm_bypass({ count: preview.budget.maxLaunches })}</span>
					</label>
				{/if}
			{/if}
			{#if extension.error}<p role="alert" class="text-destructive">{extension.error}</p>{/if}
			{#if session.actionError?.action === 'extend-budget'}
				<p role="alert" class="text-destructive">{runActionErrorText(session.actionError)}</p>
			{/if}
		</div>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={busy} onclick={onclose}
				>{m.workflow_cancel()}</button
			>
			<button
				type="button"
				class="workflow-button workflow-button-primary"
				disabled={!extension.canExtend}
				onclick={() => void extend()}>{m.workflow_budget_extend()}</button
			>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
