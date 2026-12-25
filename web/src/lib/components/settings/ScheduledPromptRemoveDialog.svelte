<script lang="ts">
	import ConfirmDialog from '$lib/components/shared/ConfirmDialog.svelte';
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

<ConfirmDialog
	open
	compact
	title={m.scheduled_prompts_remove_title()}
	description={m.scheduled_prompts_remove_confirmation({ title })}
	cancelLabel={m.scheduled_prompts_cancel()}
	cancelVariant="secondary"
	confirmLabel={removing ? m.scheduled_prompts_removing() : m.scheduled_prompts_remove()}
	pending={removing}
	showCloseButton={!removing}
	confirmDisabled={stale}
	error={stale ? m.scheduled_prompts_stale() : error}
	onConfirm={confirmRemove}
	onCancel={onClose}
/>
