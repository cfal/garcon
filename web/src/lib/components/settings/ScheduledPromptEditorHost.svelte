<script lang="ts">
	import { untrack } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import { getMinuteClock, getScheduledPrompts } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import { scheduledPromptTitle } from '$lib/scheduling/schedule-labels';
	import { sameSavedTask, type ScheduledPromptEditorRequest } from '$lib/scheduling/scheduled-prompt-editor';
	import type { ScheduledPromptDefinitionInput } from '$shared/scheduled-prompts';
	import ScheduledPromptDialog from './ScheduledPromptDialog.svelte';
	import ScheduledPromptSwitch from './ScheduledPromptSwitch.svelte';
	import ScheduledPromptRemoveDialog from './ScheduledPromptRemoveDialog.svelte';

	let { request, onClose }: {
		request: ScheduledPromptEditorRequest;
		onClose: () => void;
	} = $props();

	const prompts = getScheduledPrompts();
	const clock = getMinuteClock();
	const openedPrompt = untrack(() => request.kind === 'edit' ? request.initialPrompt : null);
	let initial = $state.raw(openedPrompt);
	let baseline = $state.raw(openedPrompt);
	let pending = $state<'save' | 'toggle' | 'remove' | null>(null);
	let error = $state<string | null>(null);
	const busy = $derived(pending !== null);
	const current = $derived(
		openedPrompt ? prompts.prompts.find((item) => item.id === openedPrompt.id) : undefined,
	);
	const stale = $derived(baseline !== null && !sameSavedTask(baseline, current));

	function reload() {
		if (!current) return;
		initial = current;
		baseline = current;
		error = null;
	}

	async function save(definition: ScheduledPromptDefinitionInput) {
		if (busy || stale) throw new Error(m.scheduled_prompts_stale());
		pending = 'save';
		error = null;
		try {
			if (initial) await prompts.update(initial.id, definition);
			else await prompts.create(definition);
		} finally {
			pending = null;
		}
	}

	async function toggle() {
		if (!current || busy || stale) return;
		pending = 'toggle';
		error = null;
		try {
			const saved = await prompts.setEnabled(current.id, !current.enabled);
			if (saved) baseline = saved;
		} catch (cause) {
			error = cause instanceof Error ? cause.message : m.scheduled_prompts_toggle_error();
		} finally {
			pending = null;
		}
	}
</script>

<ScheduledPromptDialog
	open
	currentTime={clock.currentTime}
	scheduledPrompt={initial}
	initialExistingChatId={request.kind === 'create' ? request.initialExistingChatId : null}
	locked={busy}
	{stale}
	onSave={save}
	{onClose}
>
	{#snippet management()}
		{#if baseline}
			{#if stale && !busy}
				<div role="alert" class="space-y-2 text-sm text-destructive">
					{#if current}
						<p>{m.scheduled_prompts_stale()}</p>
						<Button variant="secondary" onclick={reload}>
							{m.scheduled_prompts_reload_task()}
						</Button>
					{:else}
						{m.scheduled_prompts_gone()}
					{/if}
				</div>
			{:else}
				<div class="flex flex-wrap items-center gap-2">
					<ScheduledPromptSwitch
						title={baseline.name ?? scheduledPromptTitle(baseline.prompt)}
						enabled={current?.enabled ?? baseline.enabled}
						toggling={pending === 'toggle'}
						disabled={busy}
						onToggle={toggle}
					/>
					<div class="min-w-36 flex-1">
						<p class="text-sm font-medium">{m.scheduled_prompts_automatic_runs()}</p>
						<p class="text-xs text-muted-foreground">{m.scheduled_prompts_toggle_immediate()}</p>
					</div>
					<Button variant="destructive" disabled={busy} onclick={() => (pending = 'remove')}>
						{m.scheduled_prompts_remove()}
					</Button>
				</div>
				{#if error}<p role="alert" class="text-sm text-destructive">{error}</p>{/if}
			{/if}
		{/if}
	{/snippet}
</ScheduledPromptDialog>

{#if pending === 'remove' && baseline}
	<ScheduledPromptRemoveDialog
		scheduledPrompt={baseline}
		onRemoved={onClose}
		onClose={() => (pending = null)}
	/>
{/if}
