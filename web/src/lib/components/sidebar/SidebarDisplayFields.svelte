<script lang="ts">
	import { untrack } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import { Switch } from '$lib/components/ui/switch';
	import { getAppShell, getLocalSettings, getRemoteSettings } from '$lib/context';
	import { HOVER_CAPABLE_MEDIA_QUERY } from '$lib/layout/desktop-layout';
	import { enabledSidebarGroupingFields } from '$lib/sidebar/display/sidebar-preferences';
	import {
		sidebarDisplayOptions,
		type SidebarDisplayPreferences,
		type SidebarDisplaySection,
	} from '$lib/sidebar/display/sidebar-display-options';
	import { IDLE_DELEGATE_VISIBILITY_OPTIONS } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
	import { typographyScale } from '$lib/theme/typography';
	import { idleDelegateLabels } from './sidebar-idle-delegate-labels';
	import SidebarGroupingFields, { groupLabels } from './SidebarGroupingFields.svelte';
	import SidebarDisplayPreview from './SidebarDisplayPreview.svelte';
	import * as m from '$lib/paraglide/messages.js';

	let {
		value,
		onChange,
		initialSection = 'overview',
	}: {
		value: SidebarDisplayPreferences;
		onChange: (value: SidebarDisplayPreferences) => void;
		initialSection?: SidebarDisplaySection;
	} = $props();
	const appShell = getAppShell();
	const settings = getLocalSettings();
	const remote = getRemoteSettings();
	const preview = $derived(
		sidebarDisplayOptions(value, {
			sortMode: settings.sidebarSortMode,
			pinnedInsertPosition: remote.snapshot?.ui?.pinnedInsertPosition ?? 'top',
			chatFontScale: typographyScale('chat-list', settings.chatListFontSize),
		}),
	);
	const hover = new MediaQuery(HOVER_CAPABLE_MEDIA_QUERY);
	const fieldsId = $props.id();
	let groupingOpen = $state(untrack(() => initialSection === 'grouping'));
	const grouping = $derived(
		enabledSidebarGroupingFields(value.sidebarGroupingFields)
			.map((field) => groupLabels[field]())
			.join(' → ') || m.sidebar_group_none(),
	);
	const idleVisibility = $derived(
		value.sidebarHideIdleDelegatedChats ? value.sidebarIdleDelegateVisibility : 'all',
	);
	const layouts = [
		{ value: 'single-line', label: m.settings_sidebar_chat_item_layout_single_line },
		{ value: 'compact', label: m.settings_sidebar_compact_chat_items },
		{ value: 'detailed', label: m.settings_sidebar_chat_item_layout_detailed },
	] as const;
	const positions = [
		{ value: 'left', label: m.sidebar_position_left },
		{ value: 'right', label: m.sidebar_position_right },
	] as const;

	type ToggleKey = {
		[K in keyof SidebarDisplayPreferences]: SidebarDisplayPreferences[K] extends boolean
			? K
			: never;
	}[keyof SidebarDisplayPreferences];

	function update(changes: Partial<SidebarDisplayPreferences>) {
		onChange({ ...value, ...changes });
	}

	function setIdleVisibility(next: string) {
		const mode = IDLE_DELEGATE_VISIBILITY_OPTIONS.find((option) => option === next);
		update({
			sidebarHideIdleDelegatedChats: mode !== undefined,
			sidebarIdleDelegateVisibility: mode ?? value.sidebarIdleDelegateVisibility,
		});
	}
</script>

{#snippet choice(
	group: string,
	option: string,
	label: string,
	selected: string,
	onSelect: () => void,
)}
	<label
		class="relative flex min-h-11 min-w-0 flex-1 cursor-pointer items-center justify-center rounded-md px-1 text-center text-[13px] font-medium text-muted-foreground has-checked:bg-background has-checked:text-foreground has-checked:shadow-sm has-focus-visible:ring-2 has-focus-visible:ring-ring"
	>
		<input
			class="absolute inset-0 h-full w-full cursor-pointer opacity-0"
			type="radio"
			name={`${fieldsId}-${group}`}
			value={option}
			checked={selected === option}
			onchange={onSelect}
		/>
		{label}
	</label>
{/snippet}

{#snippet toggle(key: ToggleKey, label: string, disabled = false, hint?: string)}
	{@const hintId = hint ? `${fieldsId}-${key}-hint` : undefined}
	<label
		class="flex min-h-11 cursor-pointer items-center justify-between gap-3 py-2 has-disabled:cursor-not-allowed"
	>
		<span>
			{label}
			{#if hint}
				<span id={hintId} class="mt-0.5 block text-xs text-muted-foreground">{hint}</span>
			{/if}
		</span>
		<Switch
			checked={value[key]}
			{disabled}
			data-sidebar-section={key === 'sidebarNestDelegatedChats' ? 'delegation' : undefined}
			aria-label={label}
			aria-describedby={hintId}
			onCheckedChange={(checked) => update({ [key]: checked })}
		/>
	</label>
{/snippet}

<div class="grid min-w-0 items-start gap-2 text-sm md:grid-cols-2 md:gap-7">
	<div class="min-w-0">
		<fieldset>
			<legend class="mb-2 font-semibold">{m.settings_sidebar_chat_item_layout_heading()}</legend>
			<div class="flex rounded-lg bg-muted p-1">
				{#each layouts as layout (layout.value)}
					{@render choice('layout', layout.value, layout.label(), value.sidebarChatItemLayout, () =>
						update({ sidebarChatItemLayout: layout.value }),
					)}
				{/each}
			</div>
		</fieldset>
		{@render toggle('sidebarShowProjectPath', m.settings_sidebar_show_project_path())}
		<div class="border-y border-border py-1">
			{@render toggle('sidebarNestDelegatedChats', m.sidebar_nest_delegated_chats())}
			{#if value.sidebarNestDelegatedChats}
				<div class="ms-1.5 mb-2 border-s-2 border-border ps-3.5">
					<label class="flex flex-wrap items-center gap-x-3 gap-y-1 pb-1">
						{m.sidebar_idle_delegate_visibility()}
						<select
							class="select-native select-native-surface h-10 min-w-0 flex-1 basis-48 pointer-coarse:h-11"
							value={idleVisibility}
							onchange={(event) => setIdleVisibility(event.currentTarget.value)}
						>
							<option value="all">{m.sidebar_idle_delegate_all()}</option>
							{#each IDLE_DELEGATE_VISIBILITY_OPTIONS as mode (mode)}
								<option value={mode}>{idleDelegateLabels[mode]()}</option>
							{/each}
						</select>
					</label>
					{@render toggle(
						'collapseDelegatedChatsByDefault',
						m.settings_collapse_delegated_chats_by_default(),
						value.sidebarHideIdleDelegatedChats,
						value.sidebarHideIdleDelegatedChats
							? m.settings_collapse_delegated_chats_requires_all()
							: undefined,
					)}
					{@render toggle(
						'sidebarSeparateArchivedBranches',
						m.sidebar_separate_archived_branches(),
					)}
				</div>
			{/if}
		</div>
		<button
			type="button"
			class="flex min-h-12 w-full items-center gap-2 rounded-sm py-2 text-left focus-visible:ring-2 focus-visible:ring-ring"
			aria-expanded={groupingOpen}
			data-sidebar-section="grouping"
			aria-label={m.sidebar_group_heading()}
			aria-describedby={`${fieldsId}-grouping`}
			onclick={() => (groupingOpen = !groupingOpen)}
		>
			<span class="font-medium">{m.sidebar_group_heading()}</span>
			<span
				id={`${fieldsId}-grouping`}
				class="ms-auto min-w-0 text-end text-xs text-muted-foreground">{grouping}</span
			>
			<ChevronDown
				class={['size-4 shrink-0 text-muted-foreground', groupingOpen && 'rotate-180']}
			/>
		</button>
		{#if groupingOpen}
			<SidebarGroupingFields {value} onChange={update} />
		{/if}
	</div>
	<div class="order-first min-w-0 md:sticky md:top-0 md:order-last">
		<SidebarDisplayPreview options={preview} width={settings.sidebarWidth} />
		{#if !appShell.isMobile}
			<div class="pt-4">
				<fieldset class="mb-1">
					<legend class="mb-2 font-semibold">{m.sidebar_position()}</legend>
					<div class="flex rounded-lg bg-muted p-1">
						{#each positions as position (position.value)}
							{@render choice(
								'position',
								position.value,
								position.label(),
								value.chatListDock,
								() => update({ chatListDock: position.value }),
							)}
						{/each}
					</div>
				</fieldset>
				{@render toggle(
					'chatListAutohide',
					m.settings_autohide_sidebar(),
					!hover.current && !value.chatListAutohide,
					hover.current ? undefined : m.settings_autohide_sidebar_requires_hover(),
				)}
				{@render toggle(
					'fullscreenCoversSidebar',
					m.settings_fullscreen_covers_sidebar(),
					value.chatListAutohide,
					value.chatListAutohide ? m.settings_fullscreen_covers_sidebar_autohide() : undefined,
				)}
			</div>
		{/if}
	</div>
</div>
