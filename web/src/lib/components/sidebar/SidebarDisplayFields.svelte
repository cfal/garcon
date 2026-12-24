<script lang="ts">
	import { untrack } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import Layers from '@lucide/svelte/icons/layers';
	import GitFork from '@lucide/svelte/icons/git-fork';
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
		nestingPlacement = 'delegation',
	}: {
		value: SidebarDisplayPreferences;
		onChange: (value: SidebarDisplayPreferences) => void;
		initialSection?: SidebarDisplaySection;
		nestingPlacement?: 'layout' | 'delegation';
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
	let expanded = $state(untrack(() => initialSection));
	const grouping = $derived(
		enabledSidebarGroupingFields(value.sidebarGroupingFields)
			.map((field) => groupLabels[field]())
			.join(' → ') || m.sidebar_group_none(),
	);
	const idleVisibility = $derived(
		value.sidebarHideIdleDelegatedChats ? value.sidebarIdleDelegateVisibility : 'all',
	);
	const delegation = $derived.by(() => {
		if (!value.sidebarNestDelegatedChats) return m.sidebar_delegates_flat();

		let visibility: string;
		if (idleVisibility === 'all') {
			visibility = value.collapseDelegatedChatsByDefault
				? m.sidebar_delegates_collapsed()
				: m.sidebar_delegates_all();
		} else if (idleVisibility === 'never') {
			visibility = m.sidebar_delegates_hidden();
		} else {
			visibility = idleDelegateLabels[idleVisibility]();
		}
		return m.sidebar_delegates_nested({ visibility });
	});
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
			aria-label={label}
			aria-describedby={hintId}
			onCheckedChange={(checked) => update({ [key]: checked })}
		/>
	</label>
{/snippet}

{#snippet disclosure(section: SidebarDisplaySection, label: string, summary: string)}
	<button
		type="button"
		class="flex min-h-16 w-full items-center gap-3 rounded-sm py-3 text-left focus-visible:ring-2 focus-visible:ring-ring"
		aria-expanded={expanded === section}
		aria-label={label}
		aria-describedby={`${fieldsId}-${section}`}
		onclick={() => (expanded = expanded === section ? 'overview' : section)}
	>
		{#if section === 'grouping'}<Layers class="size-4 shrink-0 text-muted-foreground" />
		{:else}<GitFork class="size-4 shrink-0 text-muted-foreground" />{/if}
		<span class="min-w-0 flex-1 font-medium"
			>{label}
			<span
				id={`${fieldsId}-${section}`}
				class="mt-0.5 block text-xs font-normal text-muted-foreground">{summary}</span
			>
		</span>
		<ChevronDown class={['size-4 text-muted-foreground', expanded === section && 'rotate-180']} />
	</button>
{/snippet}

<div class="grid min-w-0 items-start gap-3 md:grid-cols-2 md:gap-6">
	<div class="min-w-0 divide-y divide-border text-sm">
		<div class="pb-1">
			<fieldset>
				<legend class="mb-2 font-medium">{m.settings_sidebar_chat_item_layout_heading()}</legend>
				<div class="flex rounded-lg bg-muted p-1">
					{#each layouts as layout (layout.value)}
						{@render choice(
							'layout',
							layout.value,
							layout.label(),
							value.sidebarChatItemLayout,
							() => update({ sidebarChatItemLayout: layout.value }),
						)}
					{/each}
				</div>
			</fieldset>
			{#if nestingPlacement === 'layout'}
				{@render toggle('sidebarNestDelegatedChats', m.sidebar_nest_delegated_chats())}
			{/if}
			{@render toggle('sidebarShowProjectPath', m.settings_sidebar_show_project_path())}
		</div>
		<div>
			{@render disclosure('grouping', m.sidebar_group_heading(), grouping)}
			{#if expanded === 'grouping'}
				<div class="pb-4">
					<SidebarGroupingFields {value} onChange={update} />
				</div>
			{/if}
		</div>
		{#if nestingPlacement === 'delegation' || value.sidebarNestDelegatedChats}
			<div>
				{@render disclosure('delegation', m.delegated_chats(), delegation)}
				{#if expanded === 'delegation'}
					<div class="pb-2">
						{#if nestingPlacement === 'delegation'}
							{@render toggle('sidebarNestDelegatedChats', m.sidebar_nest_delegated_chats())}
						{/if}
						{#if value.sidebarNestDelegatedChats}
							<label class="grid gap-2 py-2">
								{m.sidebar_idle_delegate_visibility()}
								<select
									class="select-native select-native-surface h-11 w-full text-base"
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
								'sidebarSeparateArchivedBranches',
								m.sidebar_separate_archived_branches(),
							)}
							{@render toggle(
								'collapseDelegatedChatsByDefault',
								m.settings_collapse_delegated_chats_by_default(),
								value.sidebarHideIdleDelegatedChats,
								value.sidebarHideIdleDelegatedChats
									? m.settings_collapse_delegated_chats_requires_all()
									: undefined,
							)}
						{/if}
					</div>
				{/if}
			</div>
		{/if}
		{#if !appShell.isMobile}
			<div class="pt-4">
				<fieldset class="mb-1">
					<legend class="mb-2 font-medium">{m.sidebar_position()}</legend>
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
	<div class="order-first min-w-0 md:sticky md:top-0 md:order-last">
		<SidebarDisplayPreview options={preview} width={settings.sidebarWidth} />
	</div>
</div>
