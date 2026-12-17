<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import type { ScheduledPrompt } from '$shared/scheduled-prompts';
	import * as m from '$lib/paraglide/messages.js';
	import { getScheduledPrompts } from '$lib/context';
	import { scheduledPromptTitle } from '$lib/scheduling/schedule-labels';
	import { sameSavedTask } from '$lib/scheduling/scheduled-prompt-editor';

	let { scheduledPrompt, onClose, onRemoved = onClose }: {
		scheduledPrompt: ScheduledPrompt;
		onRemoved?: () => void;
		onClose: () => void;
	} = $props();
	const prompts = getScheduledPrompts();
	let removing = $state(false);
	let error = $state<string | null>(null);
	const title = $derived(scheduledPrompt.name ?? scheduledPromptTitle(scheduledPrompt.prompt));
	const current = $derived(prompts.prompts.find((task) => task.id === scheduledPrompt.id));
	const stale = $derived(!removing && !sameSavedTask(scheduledPrompt, current));

	async function confirmRemove() {
		if (removing || stale) return;
		removing = true;
		error = null;
		try {
			await prompts.remove(scheduledPrompt.id);
			onRemoved();
		} catch (cause) {
			error = cause instanceof Error ? cause.message : m.scheduled_prompts_remove_error();
		} finally {
			removing = false;
		}
	}
</script>

<Dialog.Root open requestClose={() => { if (!removing) onClose(); }}>
	<Dialog.Content class="sm:max-w-md" showCloseButton={!removing}>
		<Dialog.Header>
			<Dialog.Title>{m.scheduled_prompts_remove_title()}</Dialog.Title>
			<Dialog.Description>
				{m.scheduled_prompts_remove_confirmation({ title })}
			</Dialog.Description>
		</Dialog.Header>
		{#if stale || error}
			<p role="alert" class="text-sm text-destructive">{stale ? m.scheduled_prompts_stale() : error}</p>
		{/if}
		<Dialog.Footer>
			<Button variant="secondary" onclick={onClose} disabled={removing}>
				{m.scheduled_prompts_cancel()}
			</Button>
			<Button variant="destructive" onclick={confirmRemove} disabled={removing || stale}>
				{removing ? m.scheduled_prompts_removing() : m.scheduled_prompts_remove()}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
