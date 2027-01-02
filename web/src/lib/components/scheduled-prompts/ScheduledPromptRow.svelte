<script lang="ts">
	import ScheduledRunLink from './ScheduledRunLink.svelte';

	import ScheduledPromptSwitch from '../settings/ScheduledPromptSwitch.svelte';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import { scheduledInstantLabel, scheduledRunOutcomeLabel } from '$lib/scheduling/schedule-labels';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp';
	import { QUIET_BADGE_PILL_CLASS } from '$lib/components/shared/pill-class';
	import type { ScheduledPromptMoveDirection } from '$lib/scheduling/scheduled-prompts-store.svelte';

	import ScheduledRunOutcomeIcon from '$lib/components/settings/ScheduledRunOutcomeIcon.svelte';
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import ArrowDownToLine from '@lucide/svelte/icons/arrow-down-to-line';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';
	import ArrowUpToLine from '@lucide/svelte/icons/arrow-up-to-line';
	import CalendarClock from '@lucide/svelte/icons/calendar-clock';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';

	import MessageSquare from '@lucide/svelte/icons/message-square';
	import Pause from '@lucide/svelte/icons/pause';
	import Repeat from '@lucide/svelte/icons/repeat';
	import ScrollText from '@lucide/svelte/icons/scroll-text';
	import SquarePen from '@lucide/svelte/icons/square-pen';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import * as m from '$lib/paraglide/messages.js';

	import WorkflowScheduleReview from '../workflows/WorkflowScheduleReview.svelte';
	import ScheduledPromptTarget from './ScheduledPromptTarget.svelte';
	import {
		cadenceLabel,
		runFailed,
		scheduledPromptPreview,
		soonLabel,
		type ScheduledPromptView,
	} from './scheduled-prompt-view';

	let {
		view,
		currentTime,
		focal,
		toggling,
		disabled,
		canMoveUp,
		canMoveDown,
		onOpen,
		onToggle,
		onRuns,
		onRemove,
		onMove,
		onOpenChat,
		onOpenInNewChat,
	}: {
		view: ScheduledPromptView;
		currentTime: Date;
		focal: boolean;
		toggling: boolean;
		disabled: boolean;
		canMoveUp: boolean;
		canMoveDown: boolean;
		onOpen: () => void;
		onToggle: () => void;
		onRuns: () => void;
		onRemove: () => void;
		onMove: (direction: ScheduledPromptMoveDirection) => void;
		onOpenChat: (chatId: string) => void;
		onOpenInNewChat?: () => void;
	} = $props();

	const uid = $props.id();

	const { prompt, title, lastRun, byWorkflow } = $derived(view);
	const lastRunTime = $derived(
		lastRun
			? formatRelativeTimestamp(lastRun.at, currentTime, {
					long: true,
					justNow: m.filetree_just_now(),
				})
			: null,
	);
	const { schedule, target, enabled } = $derived(prompt);
	const locked = $derived(byWorkflow || target.type === 'published-workflow');
	const openLabel = $derived(
		locked ? m.chat_board_open_chat({ title }) : m.scheduled_prompts_edit_named({ title }),
	);
	const exhausted = $derived(target.type === 'published-workflow' && target.remainingFirings === 0);
	const cadence = $derived(cadenceLabel(schedule, currentTime));
	const soon = $derived(enabled ? soonLabel(schedule.nextRunAt, currentTime) : null);
	const preview = $derived(scheduledPromptPreview(prompt));
	const failed = $derived(lastRun !== undefined && runFailed(lastRun));
	let row = $state<HTMLElement | null>(null);
	$effect(() => {
		if (focal && row) row.scrollIntoView({ block: 'nearest' });
	});
</script>

{#snippet nextRun()}
	{#if exhausted}{m.scheduled_prompts_no_runs_left()}
	{:else if enabled}{scheduledInstantLabel(schedule.nextRunAt, currentTime)}
	{:else}<span class="inline-flex items-center gap-1 align-bottom text-muted-foreground"
			><Pause class="size-3" />{m.scheduled_prompts_paused()}</span
		>{/if}
{/snippet}

<article
	bind:this={row}
	data-slot="scheduled-prompt-row"
	data-enabled={enabled}
	class={[
			'group/row row border-b border-border/65 px-4 transition-colors duration-200 sm:px-5',
			focal ? 'bg-accent/60 hover:bg-accent/60' : 'hover:bg-sidebar-chat-item-hover-bg',
		]}
>
	<button
		id={'scheduled-prompt-' + prompt.id}
		class="grid min-h-14 min-w-0 grid-cols-subgrid items-center py-2.5 text-start @min-[40rem]/library:col-span-2 @min-[60rem]/library:col-span-3"
		{disabled}
		aria-label={openLabel}
		aria-describedby={`${uid}-text ${uid}-where ${uid}-when`}
		onclick={onOpen}
	>
		<span class="flex min-w-0 items-center gap-2 sm:gap-3">
			{#if schedule.type === 'once'}<CalendarClock
					class="size-4 shrink-0 text-muted-foreground"
				/>
			{:else}<Repeat class="size-4 shrink-0 text-muted-foreground" />{/if}
			<span class="min-w-0 flex-1">
				<span class="flex min-w-0 items-center gap-2">
					<span class="truncate text-sm font-medium" {title}>{title}</span>
					{#if byWorkflow}<span
							class={QUIET_BADGE_PILL_CLASS}
							title={m.scheduled_prompts_workflow_restriction()}
							>{m.scheduled_prompts_workflow_badge()}</span
						>{/if}
				</span>
				<span
					id={uid + '-text'}
					class="hidden truncate text-xs text-muted-foreground @min-[60rem]/library:block"
					>{preview}</span
				>
				<span class="block truncate text-xs text-muted-foreground @min-[40rem]/library:hidden">
					{@render nextRun()}<span class="text-muted-foreground">&nbsp;· {soon ?? cadence}</span>
				</span>
				<span
					class="flex min-w-0 items-center gap-2 text-xs text-muted-foreground @min-[60rem]/library:hidden"
				>
					<ScheduledPromptTarget {view} />
					{#if lastRun}<span class="flex shrink-0 items-center gap-1 @min-[40rem]/library:hidden"
							><ScheduledRunOutcomeIcon
								outcome={lastRun.outcome}
								class="size-3.5"
							/>{#if failed}{scheduledRunOutcomeLabel(lastRun.outcome)}{/if}</span
						>{/if}
				</span>
			</span>
		</span>
		<span id={uid + '-where'} class="hidden min-w-0 @min-[60rem]/library:block"
			><ScheduledPromptTarget {view} detail /></span
		>
		<span id={uid + '-when'} class="hidden min-w-0 text-xs @min-[40rem]/library:block">
			<span data-slot="scheduled-prompt-next-run" class="block truncate text-foreground"
				>{@render nextRun()}</span
			>
			<span
				class="block truncate text-muted-foreground"
				data-slot="scheduled-prompt-cadence"
				title={cadence}>{soon ? `${soon} · ${cadence}` : cadence}</span
			>
		</span>
	</button>
	<div class="hidden min-w-0 items-center gap-1 text-xs @min-[40rem]/library:flex">
		{#if lastRun}
			<button
				class="group flex min-w-0 flex-1 items-start gap-2 py-1 text-start"
				data-slot="scheduled-prompt-last-run"
				aria-label={m.scheduled_prompts_runs_named({ title })}
				title={failed ? lastRun.message : undefined}
				onclick={onRuns}
			>
				<ScheduledRunOutcomeIcon outcome={lastRun.outcome} class="mt-px size-4" />
				<span class="min-w-0">
					<span class="block truncate text-foreground underline-offset-2 group-hover:underline"
						>{scheduledRunOutcomeLabel(lastRun.outcome)}</span
					>
					<time
						class="block truncate text-muted-foreground"
						datetime={lastRun.at}
						title={lastRunTime?.tooltip}>{lastRunTime?.label}</time
					>
				</span>
			</button>
			<ScheduledRunLink run={lastRun} compact {onOpenChat} />
		{:else if schedule.type === 'once'}<span class="ps-6 text-muted-foreground"
				>{m.scheduled_prompts_never_run()}</span
			>
		{:else}<span class="ps-6 text-muted-foreground" title={m.scheduled_prompts_no_runs_yet()}
				>{m.scheduled_prompts_none_since_start()}</span
			>{/if}
	</div>
	<div class="flex justify-center">
		<ScheduledPromptSwitch
			{title}
			{enabled}
			{exhausted}
			{disabled}
			{toggling}
			workflowPrompt={byWorkflow}
			{onToggle}
		/>
	</div>
	<DropdownMenu>
		<DropdownMenuTrigger
			{disabled}
			class="grid h-9 place-items-center rounded hover:bg-accent"
			aria-label={m.scheduled_prompts_more_named({ title })}
			><Ellipsis class="size-4" /></DropdownMenuTrigger
		>
		<DropdownMenuContent align="end">
			<DropdownMenuItem onSelect={onOpen}
				>{#if locked}<ScrollText />{:else}<SquarePen />{/if}{openLabel}</DropdownMenuItem
			>
			{#if view.chat}{@const { id } = view.chat}<DropdownMenuItem onSelect={() => onOpenChat(id)}
					><MessageSquare />{m.scheduled_prompts_open_chat()}</DropdownMenuItem
				>{/if}
			<DropdownMenuItem disabled={!onOpenInNewChat} onSelect={onOpenInNewChat}
				><SquarePen />{m.scheduled_prompts_open_new_chat()}</DropdownMenuItem
			>
			<DropdownMenuItem onSelect={onRuns}
				><ScrollText />{m.scheduled_prompts_run_log()}</DropdownMenuItem
			>
			<DropdownMenuSeparator />
			<DropdownMenuItem disabled={!canMoveUp} onSelect={() => onMove('top')}
				><ArrowUpToLine />{m.scheduled_prompts_move_top()}</DropdownMenuItem
			>
			<DropdownMenuItem disabled={!canMoveUp} onSelect={() => onMove('up')}
				><ArrowUp />{m.sidebar_move_up()}</DropdownMenuItem
			>
			<DropdownMenuItem disabled={!canMoveDown} onSelect={() => onMove('down')}
				><ArrowDown />{m.sidebar_move_down()}</DropdownMenuItem
			>
			<DropdownMenuItem disabled={!canMoveDown} onSelect={() => onMove('bottom')}
				><ArrowDownToLine />{m.scheduled_prompts_move_bottom()}</DropdownMenuItem
			>
			<DropdownMenuSeparator />
			<DropdownMenuItem variant="destructive" onSelect={onRemove}
				><Trash2 />{m.scheduled_prompts_remove()}</DropdownMenuItem
			>
		</DropdownMenuContent>
	</DropdownMenu>
	{#if target.type === 'published-workflow'}<div class="col-span-full">
			<WorkflowScheduleReview scheduleId={view.prompt.id} />
		</div>{/if}
</article>
