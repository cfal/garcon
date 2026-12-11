<script lang="ts">
	import { untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { isDefiniteMutationFailure } from '$lib/api/client.js';
	import { publishWorkflowDefinition } from '$lib/api/workflows.js';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import { createRandomId } from '$lib/utils/random-id.js';
	import * as m from '$lib/paraglide/messages.js';

	let { session, onclose }: { session: WorkflowDraftSession; onclose: () => void } = $props();
	let name = $state(untrack(() => session.displayName));
	let asNew = $state(untrack(() => session.published === null));
	let busy = $state(false);
	let error = $state<string | null>(null);
	let outcomeUnknown = $state(false);
	let intent: { key: string; requestId: string; definitionId: string } | null = null;

	async function publish(): Promise<void> {
		if (busy || !name.trim() || !session.canLaunch) return;
		const bundle = session.bundle;
		const existing = asNew ? null : session.published;
		const key = JSON.stringify([name.trim(), existing, bundle]);
		if (intent?.key !== key) {
			intent = {
				key,
				requestId: createRandomId(),
				definitionId: existing?.definitionId ?? createRandomId(),
			};
		}
		const current = intent;
		busy = true;
		error = null;
		outcomeUnknown = false;
		try {
			const definition = await publishWorkflowDefinition({
				requestId: current.requestId,
				definitionId: current.definitionId,
				...(existing ? { expectedRevision: existing.revision } : {}),
				name: name.trim(),
				bundle,
			});
			intent = null;
			session.setTitle(name.trim());
			session.setPublished({ definitionId: definition.definitionId, revision: definition.revision });
			onclose();
		} catch (failure) {
			const definite = isDefiniteMutationFailure(failure);
			if (definite) intent = null;
			outcomeUnknown = !definite;
			error = failure instanceof Error ? failure.message : String(failure);
		} finally {
			busy = false;
		}
	}
</script>

<Dialog.Root
	open
	onOpenChange={(open) => {
		if (!open && !busy) onclose();
	}}
>
	<Dialog.Content class="sm:max-w-md">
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
			{#if error}
				<p role="alert" class="text-destructive">
					{outcomeUnknown ? m.workflow_publish_outcome_unknown({ detail: error }) : error}
				</p>
			{/if}
			<Dialog.Footer>
				<button type="button" class="workflow-button" disabled={busy} onclick={onclose}
					>{m.workflow_cancel()}</button
				>
				<button
					type="submit"
					class="workflow-button workflow-button-primary"
					disabled={busy || !name.trim() || !session.canLaunch}
				>
					{m.workflow_publish()}
				</button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
