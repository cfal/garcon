<script lang="ts">
	import type { Snippet } from 'svelte';
	import { getMinuteClock } from '$lib/context';
	import { browserTimeZoneLabel } from '$lib/scheduling/local-schedule';
	import type { ScheduledPrompt } from '$shared/scheduled-prompts';
	import Repeat from '@lucide/svelte/icons/repeat';
	import Folder from '@lucide/svelte/icons/folder';
	import * as m from '$lib/paraglide/messages.js';
	import { Tabs } from 'bits-ui';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import CalendarClock from '@lucide/svelte/icons/calendar-clock';
	import MessageSquare from '@lucide/svelte/icons/message-square';
	import ScheduledRunsScreen from './ScheduledRunsScreen.svelte';
	let {
		tab = $bindable('prompt'),
		prompt,
		text,
		when,
		where,
		recurring,
		newChat,
		schedule,
		destination,
		onOpenChat,
	}: {
		tab?: string;
		prompt?: ScheduledPrompt;
		text: Snippet;
		when: Snippet;
		where: Snippet;
		recurring: boolean;
		newChat: boolean;
		schedule: string | null;
		destination: string;
		onOpenChat: (id: string) => void;
	} = $props();
	const clock = getMinuteClock();
	const timezone = $derived(browserTimeZoneLabel(clock.currentTime));
	const tabs = $derived([
		['prompt', m.scheduled_prompts_prompt()],
		['schedule', m.scheduled_prompts_cadence()],
		['destination', m.scheduled_prompts_where()],
		...(prompt ? [['runs', m.scheduled_prompts_preview_runs()]] : []),
	]);
</script>

<Tabs.Root bind:value={tab} class="flex min-h-0 flex-1 flex-col">
	<Tabs.List
		class="flex shrink-0 gap-3 border-b px-3 sm:gap-5"
		aria-label={m.scheduled_prompts_title()}
	>
		{#each tabs as [key, label] (key)}
			<Tabs.Trigger
				value={key}
				class="h-11 min-w-0 truncate border-b-2 border-transparent px-1 text-xs font-medium text-muted-foreground hover:text-foreground data-[state=active]:border-primary data-[state=active]:text-foreground sm:px-2 sm:text-sm"
				>{label}</Tabs.Trigger
			>
		{/each}
	</Tabs.List>
	<Tabs.Content
		value="prompt"
		class="min-h-0 flex-1 overflow-y-auto"
		data-slot="scheduled-prompts-scroll-body"
	>
		<div class="mx-auto flex h-full max-w-4xl flex-col gap-4 p-3 sm:p-5">
			<div class="grid overflow-auto min-h-52 flex-1 rounded-lg border bg-muted/40">
				{@render text()}
			</div>
			<div class="divide-y rounded-lg border text-sm">
				{#each [{ key: 'schedule', icon: recurring ? Repeat : CalendarClock, label: m.scheduled_prompts_cadence(), detail: schedule }, { key: 'destination', icon: newChat ? Folder : MessageSquare, label: m.scheduled_prompts_where(), detail: destination }] as row (row.key)}
					<button
						class="grid w-full grid-cols-[1rem_1fr_1rem] items-center gap-x-3 p-3 text-start hover:bg-muted sm:grid-cols-[1rem_7rem_1fr_1rem] sm:p-4"
						onclick={() => (tab = row.key)}
					>
						<row.icon class="size-4 text-muted-foreground" /><span>{row.label}</span><span
							class="col-start-2 truncate text-xs sm:col-start-3 sm:text-sm">{row.detail}</span
						><ChevronRight class="col-start-3 row-start-1 size-4 sm:col-start-4" />
					</button>
				{/each}
			</div>
		</div>
	</Tabs.Content>
	<Tabs.Content value="schedule" class="min-h-0 flex-1 overflow-y-auto">
		<div class="fields mx-auto max-w-3xl space-y-2 p-4 sm:p-6">
			<div class="flex min-h-7 items-center justify-between gap-3">
				<h3 class="shrink-0 text-sm font-medium">{m.scheduled_prompts_when()}</h3>
				<p
					class="min-w-0 flex-1 truncate text-xs text-muted-foreground"
					title={m.scheduled_prompts_browser_time({ timezone })}
					aria-label={m.scheduled_prompts_browser_time({ timezone })}
				>
					{timezone}
				</p>
			</div>
			{@render when()}
		</div>
	</Tabs.Content>
	<Tabs.Content value="destination" class="min-h-0 flex-1 overflow-y-auto">
		<div class="fields mx-auto max-w-3xl space-y-2 p-4 sm:p-6">
			<h3 class="flex min-h-7 items-center text-sm font-medium">
				{m.scheduled_prompts_chat_target()}
			</h3>
			{@render where()}
		</div>
	</Tabs.Content>
	{#if prompt}
		<Tabs.Content value="runs" class="flex min-h-0 flex-1 flex-col">
			{#if tab === 'runs'}<ScheduledRunsScreen {prompt} {onOpenChat} />{/if}
		</Tabs.Content>
	{/if}
</Tabs.Root>

<style>
	.fields :global(.property) {
		display: grid;
		grid-template-columns: minmax(4.5rem, 20%) minmax(0, 1fr);
		align-items: center;
		gap: 0.75rem;
		font-size: 0.875rem;
	}
	.fields :global(.property.top) {
		align-items: start;
	}
	.fields :global(.property.top > :first-child) {
		display: flex;
		align-items: center;
		min-height: 2.25rem;
	}
</style>
