<script lang="ts">
	import { sameSavedTask } from '$lib/scheduling/scheduled-prompt-editor';
	import { getExecutors, getScheduledPrompts } from '$lib/context';
	import WorkflowScheduleReview from '$lib/components/workflows/WorkflowScheduleReview.svelte';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import ScheduledPromptSwitch from '../settings/ScheduledPromptSwitch.svelte';
	import { scheduledInstantLabel } from '$lib/scheduling/schedule-labels';
	import type { ScheduledPrompt } from '$shared/scheduled-prompts';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import Info from '@lucide/svelte/icons/info';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import Pause from '@lucide/svelte/icons/pause';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import * as m from '$lib/paraglide/messages.js';
	import LibraryHeader from '../shared/LibraryHeader.svelte';
	import ScheduledPromptTabs from './ScheduledPromptTabs.svelte';
	import { cadenceLabel, soonLabel, type ScheduledPromptView } from './scheduled-prompt-view';

	let {
		initial,
		view,
		currentTime,
		onBack,
		onRemove,
		onOpenChat,
	}: {
		initial: ScheduledPrompt;
		view: ScheduledPromptView;
		currentTime: Date;
		onBack: () => void;
		onRemove: (prompt: ScheduledPrompt) => void;
		onOpenChat: (chatId: string) => void;
	} = $props();

	const prompts = getScheduledPrompts();
	const executors = getExecutors();
	const { prompt, title, byWorkflow, chat } = $derived(view);
	const { target, schedule, enabled } = $derived(prompt);
	const workflow = $derived(target.type === 'published-workflow' ? target : null);
	const exhausted = $derived(workflow?.remainingFirings === 0);
	const soon = $derived(soonLabel(schedule.nextRunAt, currentTime));
	const cadence = $derived(cadenceLabel(schedule, currentTime));
	const unverified = $derived(!prompts.hasLoaded || prompts.detailsStale);

	const stale = $derived(byWorkflow && enabled && !sameSavedTask(initial, prompt));
	export const writing = () => toggling;
	let toggling = $state(false);
	let error = $state<string | null>(null);

	async function toggle(): Promise<void> {
		if (unverified || toggling || stale) return;
		toggling = true;
		error = null;
		try {
			await prompts.setEnabled(prompt.id, !enabled);
		} catch (cause) {
			error = cause instanceof Error ? cause.message : m.scheduled_prompts_toggle_error();
		} finally {
			toggling = false;
		}
	}
</script>

<LibraryHeader backLabel={m.scheduled_prompts_back()} {onBack}>
	<div class="flex min-w-0 flex-1 items-center gap-2">
		<Dialog.Title class="truncate text-start text-base sm:text-sm" {title}>{title}</Dialog.Title>
		<span class="shrink-0 rounded-full bg-tag-purple px-2 py-0.5 text-xs text-tag-purple-foreground"
			>{m.scheduled_prompts_workflow_badge()}</span
		>
	</div>
</LibraryHeader>

<ScheduledPromptTabs
	{prompt}
	recurring={schedule.type === 'recurring'}
	newChat={!!workflow}
	schedule={enabled
		? `${scheduledInstantLabel(schedule.nextRunAt, currentTime)} · ${cadence}`
		: m.scheduled_prompts_paused()}
	destination={workflow?.target.projectPath ?? chat?.title ?? m.scheduled_prompts_chat_gone()}
	{onOpenChat}
>
	{#snippet text()}
		<section class="flex min-h-0 flex-col">
			{#if workflow}<div class="flex h-11 shrink-0 items-center border-b px-4 sm:px-5">
					<h3 class="text-sm font-medium">
						{m.workflow_schedule_review_inputs()}
					</h3>
				</div>
				<dl class="space-y-2 overflow-auto px-4 py-4 text-sm sm:px-5">
					{#each Object.entries(workflow.inputs) as [name, value] (name)}
						<div class="property">
							<dt>{name}</dt>
							<dd class="font-mono text-xs break-words">
								{typeof value === 'string' ? value : JSON.stringify(value)}
							</dd>
						</div>
					{/each}
				</dl>
			{:else}<p
					class="overflow-auto px-4 py-4 text-sm leading-6 break-words whitespace-pre-wrap sm:px-5"
				>
					{prompt.prompt}
				</p>{/if}
		</section>
	{/snippet}
	{#snippet when()}
		<dl class="space-y-2">
			<div class="property">
				<dt>{m.scheduled_prompts_next_run()}</dt>
				<dd>
					{#if exhausted}{m.scheduled_prompts_no_runs_left()}
					{:else if enabled}{scheduledInstantLabel(schedule.nextRunAt, currentTime)}{#if soon}<span
								class="text-muted-foreground">&nbsp;· {soon}</span
							>{/if}
					{:else}{m.scheduled_prompts_paused()}{/if}
				</dd>
			</div>
			<div class="property">
				<dt>{m.scheduled_prompts_repeat()}</dt>
				<dd>{cadence}</dd>
			</div>
		</dl>
	{/snippet}
	{#snippet where()}
		<dl class="space-y-2">
			{#if workflow}
				<div class="property">
					<dt>{m.scheduled_prompts_workflow_badge()}</dt>
					<dd>
						{m.scheduled_prompts_save_number({ revision: workflow.revision })} · {exhausted
							? m.scheduled_prompts_no_runs_left()
							: m.scheduled_prompts_runs_left({ count: workflow.remainingFirings })}
					</dd>
				</div>
				<div class="property">
					<dt>{m.scheduled_prompts_project()}</dt>
					<dd class="break-words">{workflow.target.projectPath}</dd>
				</div>
				{#if executors.hasRemoteExecutors}<div class="property">
						<dt>{m.executors_label()}</dt>
						<dd>{executors.label(workflow.target.executorId)}</dd>
					</div>{/if}
			{:else if target.type === 'existing-chat'}
				<div class="property">
					<dt>{m.scheduled_prompts_chat()}</dt>
					<dd class="min-w-0">
						{#if chat}<button
								class="flex max-w-full items-center gap-2 underline-offset-2 hover:underline"
								onclick={() => onOpenChat(chat.id)}
								><MessageSquare class="size-4 shrink-0 text-muted-foreground" /><span
									class="truncate">{chat.title}</span
								></button
							>
						{:else}<span class="text-destructive">{m.scheduled_prompts_chat_gone()}</span>{/if}
					</dd>
				</div>
				<div class="property">
					<dt>{m.scheduled_prompts_if_busy()}</dt>
					<dd>
						{target.busyBehavior === 'queue'
							? m.scheduled_prompts_wait()
							: m.scheduled_prompts_skip()}
					</dd>
				</div>
			{/if}
		</dl>
		{#if workflow}<WorkflowScheduleReview scheduleId={prompt.id} />{/if}
	{/snippet}
</ScheduledPromptTabs>
<footer
	class="flex shrink-0 items-center justify-between gap-3 max-sm:flex-wrap min-h-11 border-t px-4 py-2 text-xs text-muted-foreground"
>
	{#if workflow}<label class="flex cursor-pointer items-center gap-2 text-xs text-muted-foreground">
			{enabled ? m.scheduled_prompts_active() : m.scheduled_prompts_paused()}
			<ScheduledPromptSwitch
				{toggling}
				{title}
				enabled={enabled && !exhausted}
				disabled={unverified || toggling || exhausted}
				onToggle={() => void toggle()}
			/></label
		>
	{:else if enabled && !unverified}<Button
			size="sm"
			variant="secondary"
			class="shrink-0"
			disabled={toggling || stale}
			onclick={() => void toggle()}
			><Pause class="size-4" />{m.scheduled_prompts_workflow_pause()}</Button
		>{/if}
	{#if stale}<span role="alert">{m.scheduled_prompts_stale()}</span>
	{:else if error}<span
			role="alert"
			class="flex min-w-0 gap-2 max-sm:order-first max-sm:w-full text-destructive"
			><CircleAlert class="size-4 shrink-0" />{error}</span
		>
	{:else}<span class="flex min-w-0 gap-2 max-sm:order-first max-sm:w-full"
			><Info class="size-4 shrink-0" />{byWorkflow
				? m.scheduled_prompts_workflow_restriction()
				: m.scheduled_prompts_runs_workflow()}</span
		>{/if}
	<button
		class="flex shrink-0 items-center gap-2 hover:text-destructive"
		disabled={unverified || toggling || stale}
		onclick={() => onRemove(prompt)}><Trash2 class="size-4" />{m.scheduled_prompts_remove()}</button
	>
</footer>
