<script lang="ts" module>
	import type { SidebarGroupingField } from '$lib/sidebar/display/sidebar-preferences';
	import * as m from '$lib/paraglide/messages.js';

	export const groupLabels: Record<SidebarGroupingField, () => string> = {
		executor: m.sidebar_group_executor,
		project: m.sidebar_group_project,
		activity: m.sidebar_group_activity,
		status: m.sidebar_group_status,
	};
</script>

<script lang="ts">
	import { tick } from 'svelte';
	import ArrowUp from '@lucide/svelte/icons/arrow-up';
	import ArrowDown from '@lucide/svelte/icons/arrow-down';
	import X from '@lucide/svelte/icons/x';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import {
		SIDEBAR_INACTIVITY_DURATION_VALUES,
		isSidebarInactivityDuration,
		type SidebarInactivityDuration,
	} from '$lib/sidebar/display/preference-definitions.js';
	import {
		SIDEBAR_GROUPING_FIELDS,
		enabledSidebarGroupingFields,
		normalizeSidebarGroupingFields,
	} from '$lib/sidebar/display/sidebar-preferences';
	import type { SidebarDisplayPreferences } from '$lib/sidebar/display/sidebar-display-options';

	let {
		value,
		onChange,
	}: {
		value: SidebarDisplayPreferences;
		onChange: (changes: Partial<SidebarDisplayPreferences>) => void;
	} = $props();

	let announcement = $state('');
	let addControl = $state<HTMLSelectElement>();
	const fields = $derived(enabledSidebarGroupingFields(value.sidebarGroupingFields));
	const available = $derived(SIDEBAR_GROUPING_FIELDS.filter((field) => !fields.includes(field)));
	const durations: Record<SidebarInactivityDuration, () => string> = {
		'2-days': m.settings_sidebar_inactivity_duration_2_days,
		'3-days': m.settings_sidebar_inactivity_duration_3_days,
		'4-days': m.settings_sidebar_inactivity_duration_4_days,
		'5-days': m.settings_sidebar_inactivity_duration_5_days,
		'1-week': m.settings_sidebar_inactivity_duration_1_week,
		'2-weeks': m.settings_sidebar_inactivity_duration_2_weeks,
		'1-month': m.settings_sidebar_inactivity_duration_1_month,
		'2-months': m.settings_sidebar_inactivity_duration_2_months,
		'3-months': m.settings_sidebar_inactivity_duration_3_months,
	};

	function setFields(next: SidebarGroupingField[]) {
		onChange({
			sidebarGroupingFields: normalizeSidebarGroupingFields(
				next.map((field) => ({ field, enabled: true })),
			),
		});
	}

	function add(select: HTMLSelectElement) {
		const field = available.find((item) => item === select.value);
		if (field) setFields([...fields, field]);
		select.value = '';
	}

	function setDuration(duration: string) {
		if (isSidebarInactivityDuration(duration)) onChange({ sidebarInactivityDuration: duration });
	}

	async function move(index: number, offset: number, button: HTMLElement) {
		const next = [...fields];
		const target = index + offset;
		[next[index], next[target]] = [next[target], next[index]];
		setFields(next);
		announcement = m.sidebar_group_moved({
			field: groupLabels[next[target]](),
			position: target + 1,
		});
		await tick();
		if (button.hasAttribute('disabled')) {
			button
				.closest('[data-grouping-field]')
				?.querySelector<HTMLElement>('button:enabled')
				?.focus();
		} else {
			button.focus();
		}
	}

	async function remove(field: SidebarGroupingField) {
		setFields(fields.filter((item) => item !== field));
		await tick();
		addControl?.focus();
	}
</script>

{#each fields as field, index (field)}
	{@const label = groupLabels[field]()}
	<div class="flex min-h-11 items-center gap-1" data-grouping-field={field}>
		<span class="mr-1 w-4 text-muted-foreground tabular-nums">{index + 1}</span>
		<span class="min-w-0 flex-1">{label}</span>
		{#if fields.length > 1}
			<Button
				variant="ghost"
				size="icon"
				class="pointer-coarse:size-11"
				disabled={index === 0}
				aria-label={m.sidebar_group_move_up({ field: label })}
				onclick={(event) => move(index, -1, event.currentTarget)}><ArrowUp /></Button
			>
			<Button
				variant="ghost"
				size="icon"
				class="pointer-coarse:size-11"
				disabled={index === fields.length - 1}
				aria-label={m.sidebar_group_move_down({ field: label })}
				onclick={(event) => move(index, 1, event.currentTarget)}><ArrowDown /></Button
			>
		{/if}
		<Button
			variant="ghost"
			size="icon"
			class="pointer-coarse:size-11"
			aria-label={m.sidebar_group_remove({ field: label })}
			onclick={() => remove(field)}><X /></Button
		>
	</div>
	{#if field === 'project'}
		<label class="flex min-h-11 items-center justify-between gap-2 pl-6">
			{m.settings_sidebar_group_nested_project_paths()}
			<Switch
				checked={value.sidebarGroupNestedProjectPaths}
				onCheckedChange={(checked) => onChange({ sidebarGroupNestedProjectPaths: checked })}
			/>
		</label>
	{:else if field === 'activity'}
		<label class="grid gap-1 pl-6 pb-2">
			{m.settings_sidebar_inactivity_duration()}
			<select
				class="select-native select-native-surface h-11 w-full text-base"
				value={value.sidebarInactivityDuration}
				onchange={(event) => setDuration(event.currentTarget.value)}
			>
				{#each SIDEBAR_INACTIVITY_DURATION_VALUES as duration (duration)}
					<option value={duration}>{durations[duration]()}</option>
				{/each}
			</select>
		</label>
	{/if}
{/each}
{#if available.length}
	<select
		bind:this={addControl}
		class="select-native select-native-surface mt-1 h-11 w-full text-base"
		aria-label={m.sidebar_group_add()}
		onchange={(event) => add(event.currentTarget)}
	>
		<option value="">{m.sidebar_group_add()}</option>
		{#each available as field (field)}
			<option value={field}>{groupLabels[field]()}</option>
		{/each}
	</select>
{/if}
<span class="sr-only" aria-live="polite">{announcement}</span>
