<script lang="ts">
	import type { ScheduledPromptFormState } from '$lib/components/settings/scheduled-prompt-form-state.svelte';
	import { formatCompactTimeUntil, localDateValue } from '$lib/scheduling/local-schedule';
	import { scheduledInstantLabel } from '$lib/scheduling/schedule-labels';
	import { SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN } from '$shared/scheduled-prompts';
	import CalendarClock from '@lucide/svelte/icons/calendar-clock';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import Pause from '@lucide/svelte/icons/pause';
	import Repeat from '@lucide/svelte/icons/repeat';
	import * as m from '$lib/paraglide/messages.js';
	import Segments from '../shared/Segments.svelte';
	import { FIELD } from './scheduled-prompt-field-class';

	let {
		form,
		currentTime,
		upcomingRuns,
		cadence,
		issue,
		invalidField,
		paused,
		recurringSaved,
		onKeydown,
	}: {
		form: ScheduledPromptFormState;
		currentTime: Date;
		upcomingRuns: string[];
		cadence: string;
		issue: string | null;
		invalidField?: string;
		paused: boolean;
		recurringSaved: boolean;
		onKeydown: (event: KeyboardEvent) => void;
	} = $props();

	const presets = $derived([
		[15, m.scheduled_prompts_preset_minutes({ count: 15 })],
		[60, m.scheduled_prompts_hourly()],
		[1440, m.scheduled_prompts_daily()],
		[10080, m.scheduled_prompts_weekly()],
	] as const);
	const recurring = $derived(form.scheduleType === 'recurring');
	const one = $derived(form.intervalAmount === 1);
	const minimumDate = $derived(localDateValue(currentTime));
</script>

<fieldset class="space-y-2">
	<Segments
		full
		name="schedule-cadence"
		label={m.scheduled_prompts_when()}
		value={form.scheduleType}
		options={[
			{ value: 'once', label: m.scheduled_prompts_once() },
			{ value: 'recurring', label: m.scheduled_prompts_repeat() },
		]}
		onChange={(value) => (form.scheduleType = value)}
	/>
	{#if recurring}
		<div class="flex flex-wrap gap-2">
			{#each presets as [minutes, label] (minutes)}
				<button
					type="button"
					class="rounded-full border px-3 py-1.5 text-xs hover:bg-muted aria-pressed:bg-accent"
					aria-pressed={form.intervalMinutes === minutes}
					onclick={() => form.setIntervalMinutes(minutes)}>{label}</button
				>
			{/each}
		</div>
		<div class="property">
			<label for="scheduled-prompt-interval">{m.scheduled_prompts_every()}</label>
			<div class="grid grid-cols-[5rem_minmax(0,1fr)] gap-2">
				<input
					id="scheduled-prompt-interval"
					aria-invalid={invalidField === 'scheduled-prompt-interval' ? 'true' : undefined}
					type="number"
					min={SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN}
					max={form.intervalAmountMax}
					step="1"
					bind:value={form.intervalAmount}
					onkeydown={onKeydown}
					class={FIELD}
				/>
				<select
					aria-label={m.scheduled_prompts_interval_unit()}
					bind:value={form.intervalUnit}
					class="select-native h-10 border-border bg-background pl-3 text-base sm:pointer-fine:h-9 sm:pointer-fine:text-sm"
				>
					<option value="minutes"
						>{one ? m.scheduled_prompts_unit_minute() : m.scheduled_prompts_unit_minutes()}</option
					>
					<option value="hours"
						>{one ? m.scheduled_prompts_unit_hour() : m.scheduled_prompts_unit_hours()}</option
					>
					<option value="days"
						>{one ? m.scheduled_prompts_unit_day() : m.scheduled_prompts_unit_days()}</option
					>
					<option value="weeks"
						>{one ? m.scheduled_prompts_unit_week() : m.scheduled_prompts_unit_weeks()}</option
					>
				</select>
			</div>
		</div>
	{/if}
	<div class="property">
		<label for="scheduled-prompt-date">
			{#if !recurring}{m.scheduled_prompts_date()}
			{:else if recurringSaved}{m.scheduled_prompts_next_run()}
			{:else}{m.scheduled_prompts_first_run()}{/if}
		</label>
		<div class="grid grid-cols-[minmax(0,1fr)_7.75rem] [&>input]:px-2.5 gap-2">
			<input
				id="scheduled-prompt-date"
				type="date"
				min={minimumDate}
				bind:value={form.date}
				aria-invalid={invalidField === 'scheduled-prompt-date' ? 'true' : undefined}
				onkeydown={onKeydown}
				class={FIELD}
			/>
			<input
				id="scheduled-prompt-time"
				type="time"
				step="60"
				aria-label={m.scheduled_prompts_time()}
				bind:value={form.time}
				aria-invalid={invalidField === 'scheduled-prompt-time' ? 'true' : undefined}
				onkeydown={onKeydown}
				class={FIELD}
			/>
		</div>
	</div>
	{#if recurring}
		<div class="property top">
			<span>{m.scheduled_prompts_lifecycle()}</span>
			<div class="flex flex-wrap items-center gap-2">
				<Segments
					name="recurrence-end"
					label={m.scheduled_prompts_lifecycle()}
					value={form.recurrenceEnd}
					options={[
						{ value: 'forever', label: m.scheduled_prompts_never_ends() },
						{ value: 'until', label: m.scheduled_prompts_on_date() },
					]}
					onChange={(value) => (form.recurrenceEnd = value)}
				/>
				{#if form.recurrenceEnd === 'until'}
					<input
						type="date"
						id="scheduled-prompt-end"
						aria-invalid={invalidField === 'scheduled-prompt-end' ? 'true' : undefined}
						aria-label={m.scheduled_prompts_end_date()}
						min={form.date || minimumDate}
						bind:value={form.endDate}
						onkeydown={onKeydown}
						class={[FIELD, 'min-w-32 flex-1']}
					/>
				{/if}
			</div>
		</div>
	{/if}
	<div
		data-slot="scheduled-prompt-schedule-preview"
		aria-live="polite"
		class={[
			'flex items-start gap-2.5 rounded-md px-3 py-2.5 text-sm',
			issue ? 'bg-destructive/10 text-destructive' : 'border bg-background',
		]}
	>
		{#if issue}<CircleAlert class="mt-0.5 size-4 shrink-0" />{issue}
		{:else if upcomingRuns.length}
			{#if paused}<Pause class="mt-0.5 size-4 shrink-0 text-muted-foreground" />
			{:else if recurring}<Repeat class="mt-0.5 size-4 shrink-0 text-muted-foreground" />
			{:else}<CalendarClock class="mt-0.5 size-4 shrink-0 text-muted-foreground" />{/if}
			<div class="min-w-0 flex-1">
				<p class={paused ? 'text-muted-foreground' : undefined}>
					<span class="font-medium"
						>{upcomingRuns.length === 3
							? m.scheduled_prompts_next_three()
							: m.scheduled_prompts_preview_next_runs()}</span
					><span class="text-muted-foreground">&nbsp;· {cadence}</span>
				</p>
				{#if paused}<p>{m.scheduled_prompts_paused_hint()}</p>{/if}
				<ol class="mt-2 divide-y">
					{#each upcomingRuns as run (run)}{@const duration = formatCompactTimeUntil(
							run,
							currentTime,
						)}
						<li class="flex justify-between gap-4 py-2 tabular-nums">
							<span>{scheduledInstantLabel(run, currentTime)}</span><span
								class="text-xs text-muted-foreground"
								>{duration
									? m.scheduled_prompts_runs_in({ duration })
									: m.scheduled_prompts_due_now()}</span
							>
						</li>{/each}
				</ol>
			</div>
		{/if}
	</div>
</fieldset>
