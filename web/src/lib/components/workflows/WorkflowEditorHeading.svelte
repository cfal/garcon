<script lang="ts">
	import CheckCheck from '@lucide/svelte/icons/check-check';
	import { getWorkflowWorkspace } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';

	let { draftId }: { draftId: string } = $props();
	const workflows = getWorkflowWorkspace();
	const session = $derived(workflows.draft(draftId));
	const saveState = $derived.by(() => {
		if (!session) return 'unsaved';
		if (session.publishing) return 'saving';
		return session.hasUnsavedChanges ? 'unsaved' : 'saved';
	});
	const saveStatus = $derived(
		saveState === 'saving'
			? m.workflow_editor_action_saving()
			: saveState === 'saved'
				? m.workflow_editor_saved()
				: m.workflow_editor_unsaved(),
	);
</script>

{#if session}
	<div
		class="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1"
		data-workflow-editor-heading
	>
		<input
			class="workflow-input name min-w-0"
			aria-label={m.workflow_name_label()}
			placeholder={session.validation.result?.response.program?.name || m.workflow_untitled()}
			value={session.title}
			disabled={session.publishing}
			oninput={(event) => session.setTitle(event.currentTarget.value)}
			data-workflow-name
		/>
		<span
			class="inline-flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground"
			role="status"
			data-workflow-save-status
			data-save-state={saveState}
		>
			{#if saveState === 'saved'}<CheckCheck class="size-3.5" aria-hidden="true" />{/if}
			{saveStatus}
		</span>
		{#if session.persistFailed}
			<span role="alert" class="basis-full text-xs text-destructive" data-workflow-persist-failed>
				{session.persistResult === 'conflict'
					? m.workflow_persist_conflict()
					: m.workflow_persist_failed()}
			</span>
		{:else if !session.persistPending}
			<span class="sr-only" data-workflow-draft-status
				>{m.workflow_editor_action_saved_device()}</span
			>
		{/if}
	</div>
{/if}

<style>
	.name {
		width: min(17.5rem, 55vw);
	}
	@media (width < 40rem) {
		.name {
			width: 100%;
			padding-left: 0.375rem;
			border-color: transparent;
			background: transparent;
			font-size: max(16px, 0.9375rem);
			font-weight: 600;
		}
		.name:hover,
		.name:focus-visible {
			border-color: hsl(var(--border));
			background: hsl(var(--background));
		}
	}
</style>
