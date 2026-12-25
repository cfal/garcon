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
	import Plus from '@lucide/svelte/icons/plus';
	import X from '@lucide/svelte/icons/x';
	import { Button } from '$lib/components/ui/button';
	import { Switch } from '$lib/components/ui/switch';
	import { getOptionalTransientLayers } from '$lib/context';
	import { allocateTransientLayerId } from '$lib/workspace/transient-layer-id';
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
	import { SidebarGroupingDragState } from './SidebarGroupingDragState.svelte.js';
	import SidebarGroupingHandle from './SidebarGroupingHandle.svelte';

	let {
		value,
		onChange,
	}: {
		value: SidebarDisplayPreferences;
		onChange: (changes: Partial<SidebarDisplayPreferences>) => void;
	} = $props();

	let announced = $state<{ field: SidebarGroupingField; index: number } | null>(null);
	let list = $state<HTMLOListElement | null>(null);
	let addGroup = $state<HTMLElement | null>(null);
	const helpId = $props.id();
	const dragLayerId = allocateTransientLayerId('sidebar-grouping-drag');
	const transientLayers = getOptionalTransientLayers();
	const fields = $derived(enabledSidebarGroupingFields(value.sidebarGroupingFields));
	const announcement = $derived(
		announced && fields[announced.index] === announced.field
			? m.sidebar_group_moved({
					field: groupLabels[announced.field](),
					position: announced.index + 1,
				})
			: '',
	);
	const available = $derived(SIDEBAR_GROUPING_FIELDS.filter((field) => !fields.includes(field)));
	const reorderable = $derived(fields.length > 1);
	const optionIndentClass = $derived(
		reorderable ? 'pl-3 @min-[26rem]:pl-11 @min-[26rem]:pointer-coarse:pl-13' : 'pl-3',
	);
	const drag = new SidebarGroupingDragState({
		get fields() {
			return fields;
		},
		get list() {
			return list;
		},
		onReorder: (field, to) => void reorder(field, to),
	});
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

	$effect(() => {
		if (!drag.tracking || !transientLayers) return;
		return transientLayers.register({
			id: dragLayerId,
			kind: 'popover',
			modality: 'nonmodal',
			isOpen: () => drag.tracking,
			element: () => list,
			onEscape: () => {
				drag.cancel();
				return true;
			},
			restoreFocus: () => undefined,
		});
	});

	function setFields(next: SidebarGroupingField[]) {
		onChange({
			sidebarGroupingFields: normalizeSidebarGroupingFields(
				next.map((field) => ({ field, enabled: true })),
			),
		});
	}

	function announcePosition(field: SidebarGroupingField, index: number) {
		announced = { field, index };
	}

	async function add(field: SidebarGroupingField) {
		const position = available.indexOf(field);
		const nextFields = [...fields, field];
		setFields(nextFields);
		announcePosition(field, nextFields.length - 1);
		await tick();
		const next = available[position] ?? available[position - 1];
		if (next) focusAdd(next);
		else focusRow(field, ':is([data-grouping-handle], button)');
	}

	function setDuration(duration: string) {
		if (isSidebarInactivityDuration(duration)) onChange({ sidebarInactivityDuration: duration });
	}

	function focusRow(field: SidebarGroupingField, selector: string) {
		const target = list?.querySelector<HTMLElement>(`[data-grouping-field="${field}"] ${selector}`);
		target?.focus({ preventScroll: true });
		target?.scrollIntoView({ block: 'nearest' });
	}

	function focusAdd(field: SidebarGroupingField) {
		addGroup?.querySelector<HTMLElement>(`[data-grouping-add="${field}"]`)?.focus();
	}

	async function reorder(field: SidebarGroupingField, to: number) {
		const next = fields.filter((item) => item !== field);
		next.splice(to, 0, field);
		setFields(next);
		announcePosition(field, to);
		await tick();
		focusRow(field, '[data-grouping-handle]');
	}

	function moveBy(field: SidebarGroupingField, direction: -1 | 1) {
		const target = fields.indexOf(field) + direction;
		if (!drag.tracking && target >= 0 && target < fields.length) void reorder(field, target);
	}

	async function remove(field: SidebarGroupingField) {
		announced = null;
		setFields(fields.filter((item) => item !== field));
		await tick();
		focusAdd(field);
	}
</script>

{#if fields.length}
	<ol bind:this={list} class="divide-y divide-border rounded-lg border border-border">
		{#each fields as field, index (field)}
			{@const label = groupLabels[field]()}
			{@const offset = drag.offset(index)}
			<li
				data-grouping-field={field}
				class={[
					'bg-background first:rounded-t-lg last:rounded-b-lg',
					drag.isDragging(field) && 'relative z-10 rounded-lg shadow-lg ring-1 ring-border',
					drag.active && !drag.isDragging(field)
						? 'transition-transform duration-150 motion-reduce:transition-none'
						: 'transition-none',
				]}
				style:transform={offset ? `translateY(${offset}px)` : undefined}
			>
				<div class={['flex min-h-11 items-center gap-1 pr-1', reorderable ? 'pl-1' : 'pl-3']}>
					{#if reorderable}
						<SidebarGroupingHandle
							{field}
							{label}
							{drag}
							describedBy={helpId}
							isFirst={index === 0}
							isLast={index === fields.length - 1}
							onMove={(direction) => moveBy(field, direction)}
						/>
					{/if}
					<span class="min-w-0 flex-1 font-medium">{label}</span>
					<Button
						variant="ghost"
						size="icon"
						class="text-muted-foreground pointer-coarse:size-11"
						aria-label={m.sidebar_group_remove({ field: label })}
						onclick={() => remove(field)}><X /></Button
					>
				</div>
				{#if field === 'project'}
					<label
						class={[
							'flex min-h-8 items-center justify-between gap-3 pr-3 pb-2 text-muted-foreground pointer-coarse:min-h-11',
							optionIndentClass,
						]}
					>
						<span class="min-w-0">{m.settings_sidebar_group_nested_project_paths()}</span>
						<Switch
							class="shrink-0"
							checked={value.sidebarGroupNestedProjectPaths}
							onCheckedChange={(checked) => onChange({ sidebarGroupNestedProjectPaths: checked })}
						/>
					</label>
				{:else if field === 'activity'}
					<label
						class={[
							'flex min-h-8 flex-wrap items-center justify-between gap-x-3 gap-y-1 pr-3 pb-2 text-muted-foreground pointer-coarse:min-h-11',
							optionIndentClass,
						]}
					>
						{m.settings_sidebar_inactivity_duration()}
						<select
							class="select-native select-native-surface select-native-compact min-w-0 max-w-full pointer-coarse:min-h-11"
							value={value.sidebarInactivityDuration}
							onchange={(event) => setDuration(event.currentTarget.value)}
						>
							{#each SIDEBAR_INACTIVITY_DURATION_VALUES as duration (duration)}
								<option value={duration}>{durations[duration]()}</option>
							{/each}
						</select>
					</label>
				{/if}
			</li>
		{/each}
	</ol>
	{#if reorderable}
		<p id={helpId} class="sr-only">{m.sidebar_group_reorder_help()}</p>
	{/if}
{/if}
{#if available.length}
	<div
		bind:this={addGroup}
		role="group"
		aria-label={m.sidebar_group_add()}
		class={['flex flex-wrap gap-2', fields.length > 0 && 'mt-3']}
	>
		{#each available as field (field)}
			{@const label = groupLabels[field]()}
			<Button
				variant="outline"
				size="sm"
				class="h-auto min-h-8 rounded-full py-1 pointer-coarse:min-h-11"
				data-grouping-add={field}
				aria-label={m.sidebar_group_add_field({ field: label })}
				onclick={() => add(field)}><Plus />{label}</Button
			>
		{/each}
	</div>
{/if}
<span class="sr-only" aria-live="polite">{announcement}</span>
