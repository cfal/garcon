<script lang="ts">
	import ScheduledRunLink from './ScheduledRunLink.svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { getMinuteClock, getScheduledPrompts } from '$lib/context';

	import { formatScheduledInstant } from '$lib/scheduling/local-schedule';
	import {
		scheduledInstantLabel,
		scheduledRunOutcomeLabel,
		scheduledRunSourceLabel,
	} from '$lib/scheduling/schedule-labels';

	import ScheduledRunOutcomeIcon from '$lib/components/settings/ScheduledRunOutcomeIcon.svelte';
	import type { ScheduledPrompt } from '$shared/scheduled-prompts';

	import X from '@lucide/svelte/icons/x';
	import LibraryFilter from '../shared/LibraryFilter.svelte';
	import LibraryHeader from '../shared/LibraryHeader.svelte';
	import LibraryTable from '../shared/LibraryTable.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { runFailed, scheduledPromptName } from './scheduled-prompt-view';

	let {
		prompt,
		onBack,
		onOpenChat,
	}: {
		prompt?: ScheduledPrompt;
		onBack?: () => void;
		onOpenChat: (chatId: string) => void;
	} = $props();

	const prompts = getScheduledPrompts();

	const clock = getMinuteClock();
	const currentTime = $derived(clock.currentTime);
	let query = $state('');
	let filter = $state<'all' | 'problems'>('all');
	let onlyPrompt = $state(true);
	const single = $derived(!!prompt && onlyPrompt);
	const inScope = $derived(
		prompts.runLog.filter((run) => !single || run.scheduledPromptId === prompt?.id).toReversed(),
	);
	const searchLabel = $derived(
		single ? m.scheduled_prompts_message_filter() : m.scheduled_prompts_run_filter_placeholder(),
	);
	const visible = $derived.by(() => {
		const needle = query.trim().toLowerCase();
		return inScope.filter(
			(run) =>
				(filter === 'all' || runFailed(run)) &&
				(!needle ||
					run.message.toLowerCase().includes(needle) ||
					(!single && scheduledRunSourceLabel(run).toLowerCase().includes(needle))),
		);
	});
</script>

{#if onBack}<LibraryHeader backLabel={m.scheduled_prompts_back()} {onBack}>
		<Dialog.Title class="min-w-0 truncate text-start text-base"
			>{m.scheduled_prompts_run_log()}</Dialog.Title
		>
		{#if prompt && onlyPrompt}<button
				class="flex min-w-0 items-center gap-1.5 rounded-full border bg-muted px-2.5 py-1 text-xs hover:bg-accent"
				title={m.scheduled_prompts_show_all_runs()}
				aria-label={m.scheduled_prompts_show_all_runs()}
				onclick={() => (onlyPrompt = false)}
				><span class="truncate">{scheduledPromptName(prompt)}</span><X
					class="size-3 shrink-0"
				/></button
			>{/if}
	</LibraryHeader>{/if}
<LibraryFilter
	bind:query
	bind:filter
	label={searchLabel}
	options={[
		{ value: 'all', label: m.preambles_all_filter() },
		{
			value: 'problems',
			label: m.scheduled_prompts_problems(),
			count: inScope.filter(runFailed).length,
		},
	]}
/>
<LibraryTable
	columns={[
		'[--columns:minmax(0,1fr)_auto]',
		onBack
			? 'sm:[--columns:minmax(0,1fr)_22%_19%_9.5rem]'
			: 'sm:[--columns:minmax(0,1fr)_25%_9.5rem]',
	].join(' ')}
>
	{#snippet head()}
		<span>{m.scheduled_prompts_result()}</span>
		{#if onBack}<span class="max-sm:hidden">{m.scheduled_prompts_prompt()}</span>{/if}
		<span class="max-sm:hidden">{m.scheduled_prompts_when()}</span>
		<span></span>
	{/snippet}
	<ol>
		{#each visible as run, index (`${visible.length - index}:${run.at}`)}
			{@const source = scheduledRunSourceLabel(run)}
			<li
				data-slot="scheduled-run-entry"
				class="row min-h-12.5 border-b border-border/65 px-4 py-2 transition-colors duration-200 hover:bg-sidebar-chat-item-hover-bg sm:px-5"
			>
				<div class="flex min-w-0 items-start gap-3">
					<ScheduledRunOutcomeIcon outcome={run.outcome} class="mt-0.5 size-4" />
					<div class="min-w-0">
						<p class="text-sm">{scheduledRunOutcomeLabel(run.outcome)}</p>
						{#if runFailed(run)}<p class="text-xs break-words text-muted-foreground">
								{run.message}
							</p>{/if}
						<p class="truncate text-xs text-muted-foreground sm:hidden">
							{#if onBack}{source} ·
							{/if}{scheduledInstantLabel(run.at, currentTime)}
						</p>
					</div>
				</div>
				{#if onBack}<p class="truncate text-xs max-sm:hidden" title={source}>{source}</p>{/if}
				<time
					class="text-xs text-muted-foreground max-sm:hidden"
					datetime={run.at}
					title={formatScheduledInstant(run.at)}>{scheduledInstantLabel(run.at, currentTime)}</time
				>
				<div class="text-end">
					<ScheduledRunLink {run} {onOpenChat} />
				</div>
			</li>
		{:else}
			<li class="p-4 text-sm text-muted-foreground">
				{inScope.length ? m.scheduled_prompts_run_no_matches() : m.scheduled_prompts_no_runs_yet()}
			</li>
		{/each}
	</ol>
</LibraryTable>
{#if onBack}<footer
		class="flex shrink-0 items-center justify-between gap-2 border-t px-4 py-3 text-xs text-muted-foreground"
	>
		<span>{m.scheduled_prompts_run_log()} · {visible.length}</span>
		<span class="text-end">{m.scheduled_prompts_run_log_scope()}</span>
	</footer>{:else}<p class="px-4 py-2 text-end text-xs text-muted-foreground">
		{m.scheduled_prompts_run_log_scope()}
	</p>{/if}
