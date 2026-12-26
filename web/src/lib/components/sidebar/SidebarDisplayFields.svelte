<script lang="ts">
	import { untrack } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import Rows3 from '@lucide/svelte/icons/rows-3';
	import ListTree from '@lucide/svelte/icons/list-tree';
	import PanelLeft from '@lucide/svelte/icons/panel-left';
	import * as Tabs from '$lib/components/ui/tabs';
	import { Switch } from '$lib/components/ui/switch';
	import { getAppShell, getLocalSettings, getRemoteSettings } from '$lib/context';
	import { parseChatItemLayout } from '$lib/layout/chat-item-layout';
	import { HOVER_CAPABLE_MEDIA_QUERY } from '$lib/layout/desktop-layout';
	import { enabledSidebarGroupingFields } from '$lib/sidebar/display/sidebar-preferences';
	import {
		sidebarDisplayOptions,
		type SidebarDisplayPreferences,
		type SidebarDisplaySection,
	} from '$lib/sidebar/display/sidebar-display-options';
	import { IDLE_DELEGATE_VISIBILITY_OPTIONS } from '$lib/sidebar/display/sidebar-idle-delegated-chats';
	import { typographyScale } from '$lib/theme/typography';
	import { displayDensityScale, uiZoomScale } from '$lib/theme/display-scale';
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
			uiScale: uiZoomScale(settings.uiZoom),
			densityScale: displayDensityScale(settings.displayDensity),
		}),
	);
	const hover = new MediaQuery(HOVER_CAPABLE_MEDIA_QUERY);
	const fieldsId = $props.id();
	let selectedTab = $state<string>(
		untrack(() => (initialSection === 'delegation' ? 'overview' : initialSection)),
	);
	$effect.pre(() => {
		if (appShell.isMobile && selectedTab === 'position') selectedTab = 'overview';
	});
	const groups = $derived(enabledSidebarGroupingFields(value.sidebarGroupingFields));
	const idleVisibility = $derived(
		value.sidebarHideIdleDelegatedChats ? value.sidebarIdleDelegateVisibility : 'all',
	);
	const layouts = [
		{ value: 'single-line', label: m.settings_sidebar_chat_item_layout_single_line },
		{ value: 'compact', label: m.settings_sidebar_compact_chat_items },
		{ value: 'detailed', label: m.settings_sidebar_chat_item_layout_detailed },
	] as const;
	const idleOptions = [
		{ value: 'all', label: m.sidebar_idle_delegate_all },
		...IDLE_DELEGATE_VISIBILITY_OPTIONS.map((mode) => ({
			value: mode,
			label: idleDelegateLabels[mode],
		})),
	];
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

	function setLayout(next: string) {
		const layout = parseChatItemLayout(next);
		if (layout) update({ sidebarChatItemLayout: layout });
	}

	function setIdleVisibility(next: string) {
		const mode = IDLE_DELEGATE_VISIBILITY_OPTIONS.find((option) => option === next);
		update({
			sidebarHideIdleDelegatedChats: mode !== undefined,
			sidebarIdleDelegateVisibility: mode ?? value.sidebarIdleDelegateVisibility,
		});
	}
</script>

{#snippet dropdown(
	label: string,
	options: readonly { value: string; label: () => string }[],
	selected: string,
	onSelect: (next: string) => void,
)}
	<label
		class="grid grid-cols-1 items-center gap-x-3 gap-y-1 py-1 @min-[26rem]:grid-cols-[1fr_max(14rem,14em)]"
	>
		{label}
		<select
			class="select-native select-native-surface min-h-10 w-full min-w-0 pr-7 pointer-coarse:min-h-11"
			value={selected}
			onchange={(event) => onSelect(event.currentTarget.value)}
		>
			{#each options as option (option.value)}
				<option value={option.value}>{option.label()}</option>
			{/each}
		</select>
	</label>
{/snippet}

{#snippet toggle(key: ToggleKey, label: string, disabled = false, hint?: string)}
	{@const hintId = hint ? `${fieldsId}-${key}-hint` : undefined}
	<label
		class="flex min-h-10 cursor-pointer items-center justify-between gap-3 py-1.5 pointer-coarse:min-h-11 has-disabled:cursor-not-allowed"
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

<div class="flex min-w-0 flex-col gap-2 text-sm">
	<SidebarDisplayPreview options={preview} width={settings.sidebarWidth} />
	<Tabs.Root
		bind:value={selectedTab}
		class="@container min-w-0 min-h-[max(25rem,24em)] max-sm:min-h-[max(25rem,27em)] pointer-coarse:max-sm:min-h-[max(27rem,27em)]"
	>
		<Tabs.List aria-label={m.sidebar_display_configure()} class="w-full h-11">
			<Tabs.Trigger value="overview" aria-label={m.settings_layout()} title={m.settings_layout()}>
				<Rows3 />
				<span class="hidden @min-[20rem]:inline">{m.settings_layout()}</span>
			</Tabs.Trigger>
			<Tabs.Trigger
				value="grouping"
				data-sidebar-section="grouping"
				aria-label={m.sidebar_group_heading()}
				aria-describedby={groups.length ? `${fieldsId}-groups` : undefined}
				title={m.sidebar_group_heading()}
			>
				<ListTree />
				<span class="hidden @min-[20rem]:inline">{m.sidebar_group_heading()}</span>
				{#if groups.length}
					<span class="rounded-full bg-background px-1.5 text-xs text-muted-foreground"
						>{groups.length}</span
					>
					<span id={`${fieldsId}-groups`} class="sr-only">
						{groups.map((group) => groupLabels[group]()).join(', ')}
					</span>
				{/if}
			</Tabs.Trigger>
			{#if !appShell.isMobile}
				<Tabs.Trigger
					value="position"
					data-sidebar-section="position"
					aria-label={m.sidebar_position()}
					title={m.sidebar_position()}
				>
					<PanelLeft />
					<span class="hidden @min-[20rem]:inline">{m.sidebar_position()}</span>
				</Tabs.Trigger>
			{/if}
		</Tabs.List>
		<Tabs.Content value="overview">
			{@render dropdown(
				m.settings_sidebar_chat_item_layout_heading(),
				layouts,
				value.sidebarChatItemLayout,
				setLayout,
			)}
			{@render toggle('sidebarShowProjectPath', m.settings_sidebar_show_project_path())}
			<div class="border-t border-border py-1">
				{@render toggle('sidebarNestDelegatedChats', m.sidebar_nest_delegated_chats())}
				{#if value.sidebarNestDelegatedChats}
					{@render dropdown(
						m.sidebar_idle_delegate_visibility(),
						idleOptions,
						idleVisibility,
						setIdleVisibility,
					)}
					{@render toggle(
						'collapseDelegatedChatsByDefault',
						m.settings_collapse_delegated_chats_by_default(),
					)}
					{@render toggle(
						'sidebarSeparateArchivedBranches',
						m.sidebar_separate_archived_branches(),
					)}
				{/if}
			</div>
		</Tabs.Content>
		<Tabs.Content value="grouping">
			{#if selectedTab === 'grouping'}
				<p class="mb-2 text-sm text-muted-foreground">{m.sidebar_group_description()}</p>
				<SidebarGroupingFields {value} onChange={update} />
			{/if}
		</Tabs.Content>
		{#if !appShell.isMobile}
			<Tabs.Content value="position" class="pt-1">
				<div
					class="grid grid-cols-1 items-center gap-x-3 gap-y-1 @min-[26rem]:grid-cols-[1fr_max(14rem,14em)]"
					role="radiogroup"
					aria-labelledby={`${fieldsId}-position`}
				>
					<span id={`${fieldsId}-position`}>{m.sidebar_position()}</span>
					<div class="flex h-10 rounded-lg bg-muted p-1 pointer-coarse:h-12">
						{#each positions as position (position.value)}
							<label
								class="relative flex min-w-0 flex-1 cursor-pointer items-center justify-center rounded-md px-1 text-center text-[13px] font-medium text-muted-foreground has-checked:bg-background has-checked:text-foreground has-checked:shadow-sm has-focus-visible:ring-2 has-focus-visible:ring-ring"
							>
								<input
									class="absolute inset-0 h-full w-full cursor-pointer opacity-0"
									type="radio"
									name={`${fieldsId}-position`}
									value={position.value}
									checked={value.chatListDock === position.value}
									onchange={() => update({ chatListDock: position.value })}
								/>
								{position.label()}
							</label>
						{/each}
					</div>
				</div>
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
			</Tabs.Content>
		{/if}
	</Tabs.Root>
</div>

<style>
	@media (width < 40rem), (pointer: coarse) {
		select {
			font-size: clamp(16px, 7cqi, var(--text-sm));
		}
	}
</style>
