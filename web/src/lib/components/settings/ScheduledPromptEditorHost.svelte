<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import { onMount, untrack } from 'svelte';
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
	onMount(() => prompts.watchDetails());
	const openedPrompt = untrack(() => request.kind === 'create' ? null : request.initialPrompt);
	const restricted = $derived(request.kind === 'workflow-prompt' || (openedPrompt && prompts.isWorkflowPrompt(openedPrompt.id)));
	let initial = $state.raw(openedPrompt);
	let baseline = $state.raw(openedPrompt);
	let pending = $state<'save' | 'toggle' | 'remove' | null>(null);
	let removal = $state.raw<typeof openedPrompt>(null);
	let error = $state<string | null>(null);
	const busy = $derived(pending !== null);
	const unverified = $derived(!prompts.hasLoaded || prompts.detailsStale);
	const locked = $derived(busy || unverified);
	const current = $derived(
		openedPrompt ? prompts.prompts.find((item) => item.id === openedPrompt.id) : undefined,
	);
	const stale = $derived(!unverified && baseline !== null && !sameSavedTask(baseline, current));

	function reload() {
		if (!current) return;
		initial = current;
		baseline = current;
		error = null;
	}

	async function save(definition: ScheduledPromptDefinitionInput) {
		if (locked || stale || restricted) throw new Error(m.scheduled_prompts_stale());
		pending = 'save';
		error = null;
		try {
			if (initial) await prompts.update(initial.id, definition);
			else await prompts.create(definition);
		} finally {
			pending = null;
		}
	}

	function requestRemoval() {
		if (!current || locked) return;
		removal = current;
		pending = 'remove';
	}

	async function toggle() {
		if (!current || locked || stale || (restricted && !current.enabled)) return;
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

{#snippet refreshStatus()}
	{#if unverified}
		{#if prompts.error}
			<p role="alert" class="text-sm text-destructive">{prompts.error}</p>
			<Button variant="secondary" onclick={() => void prompts.refreshInBackground()}>
				{m.scheduled_prompts_retry()}
			</Button>
		{:else}
			<p role="status">{m.scheduled_prompts_loading()}</p>
		{/if}
	{/if}
{/snippet}

{#if restricted && baseline}
	<Dialog.Root open requestClose={() => { if (!busy) onClose(); }}>
		<Dialog.Content class="sm:max-w-md" showCloseButton={!busy}>
			<Dialog.Header>
				<Dialog.Title>{m.scheduled_prompts_workflow_title()}</Dialog.Title>
				<Dialog.Description>{m.scheduled_prompts_workflow_restriction()}</Dialog.Description>
			</Dialog.Header>
			<p class="max-h-48 overflow-auto whitespace-pre-wrap break-words text-sm">{baseline.prompt}</p>
			{@render refreshStatus()}
			{#if !unverified && !current}
				<p role="alert">{m.scheduled_prompts_gone()}</p>
			{:else if current && !current.enabled}
				<p role="status">{m.scheduled_prompts_paused()}</p>
			{:else if stale}
				<p role="alert">{m.scheduled_prompts_stale()}</p>
			{/if}
			{#if error}<p role="alert" class="text-sm text-destructive">{error}</p>{/if}
			<Dialog.Footer>
				<Button variant="secondary" disabled={busy} onclick={onClose}>{m.scheduled_prompts_cancel()}</Button>
				<Button variant="destructive" disabled={locked || !current} onclick={requestRemoval}>
					{m.scheduled_prompts_remove()}
				</Button>
				{#if current?.enabled}
					<Button disabled={locked || stale} onclick={toggle}>{m.scheduled_prompts_workflow_pause()}</Button>
				{/if}
			</Dialog.Footer>
		</Dialog.Content>
	</Dialog.Root>
{:else}
	<ScheduledPromptDialog
		open
		currentTime={clock.currentTime}
		scheduledPrompt={initial}
		initialExistingChatId={request.kind === 'create' ? request.initialExistingChatId : null}
		locked={busy}
		stale={stale || unverified}
		onSave={save}
		{onClose}
	>
		{#snippet management()}
			{@render refreshStatus()}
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
							disabled={locked}
							onToggle={toggle}
						/>
						<div class="min-w-36 flex-1">
							<p class="text-sm font-medium">{m.scheduled_prompts_automatic_runs()}</p>
							<p class="text-xs text-muted-foreground">{m.scheduled_prompts_toggle_immediate()}</p>
						</div>
						<Button variant="destructive" disabled={locked} onclick={requestRemoval}>
							{m.scheduled_prompts_remove()}
						</Button>
					</div>
					{#if error}<p role="alert" class="text-sm text-destructive">{error}</p>{/if}
				{/if}
			{/if}
		{/snippet}
	</ScheduledPromptDialog>
{/if}

{#if pending === 'remove' && removal}
	<ScheduledPromptRemoveDialog
		scheduledPrompt={removal}
		onRemoved={onClose}
		onClose={() => (pending = null)}
	/>
{/if}
