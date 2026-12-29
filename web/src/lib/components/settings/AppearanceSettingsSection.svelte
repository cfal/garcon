<script lang="ts">
	import { Switch } from '$lib/components/ui/switch/index.js';
	import { getLocalSettings } from '$lib/context';
	import {
		isChatMaxWidth,
		type ChatMaxWidth,
	} from '$lib/chat/conversation/preference-definitions.js';
	import {
		INLINE_IMAGE_THUMBNAIL_SIZE_VALUES,
		INLINE_MERMAID_THUMBNAIL_SIZE_VALUES,
		USER_MESSAGE_ALIGNMENT_VALUES,
		isUserMessageAlignment,
		isInlineImageThumbnailSize,
		isInlineMermaidThumbnailSize,
		type InlineImageThumbnailSize,
		type InlineMermaidThumbnailSize,
		type UserMessageAlignment,
	} from '$lib/chat/transcript/preference-definitions.js';
	import {
		WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MAX_PX,
		WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MIN_PX,
	} from '$lib/workspace/preference-definitions.js';
	import { MOBILE_NAVIGATION_EXTRA_VALUES } from '$lib/layout/mobile-navigation';
	import { MOBILE_NAVIGATION_EXTRA_LABELS } from '$lib/components/workspace/mobile-workspace-tabs';
	import {
		DEFAULT_UI_ZOOM,
		DISPLAY_DENSITY_OPTIONS,
		UI_ZOOM_OPTIONS,
		isDisplayDensityPreference,
		isUiZoomPreference,
		type DisplayDensityPreference,
	} from '$lib/theme/display-scale.js';
	import * as m from '$lib/paraglide/messages.js';
	import LanguageSelect from '$lib/components/shared/LanguageSelect.svelte';
	import { Button } from '$lib/components/ui/button';
	import ThemeSettingsCard from './ThemeSettingsCard.svelte';
	import TypographySettings from './TypographySettings.svelte';

	let { onConfigureSidebar }: { onConfigureSidebar: () => void } = $props();
	const ls = getLocalSettings();
	const chatMaxWidthOptions: Array<{ value: ChatMaxWidth; label: () => string }> = [
		{ value: 'none', label: m.settings_chat_max_width_none },
		{ value: 'large', label: m.settings_chat_max_width_large },
		{ value: 'medium', label: m.settings_chat_max_width_medium },
		{ value: 'small', label: m.settings_chat_max_width_small },
	];
	const userMessageAlignmentLabels: Record<UserMessageAlignment, () => string> = {
		left: m.settings_user_message_alignment_left,
		right: m.settings_user_message_alignment_right,
	};
	const inlineImageThumbnailSizeLabels: Record<InlineImageThumbnailSize, () => string> = {
		small: m.settings_inline_image_thumbnail_size_small,
		medium: m.settings_inline_image_thumbnail_size_medium,
		large: m.settings_inline_image_thumbnail_size_large,
		full: m.settings_inline_image_thumbnail_size_full,
	};
	const inlineMermaidThumbnailSizeLabels: Record<InlineMermaidThumbnailSize, () => string> = {
		small: m.settings_inline_mermaid_thumbnail_size_small,
		medium: m.settings_inline_mermaid_thumbnail_size_medium,
		large: m.settings_inline_mermaid_thumbnail_size_large,
		full: m.settings_inline_mermaid_thumbnail_size_full,
	};
	const displayDensityLabels: Record<DisplayDensityPreference, () => string> = {
		compact: m.settings_display_density_compact,
		default: m.settings_display_density_default,
		comfortable: m.settings_display_density_comfortable,
	};

	function setUiZoom(value: string): void {
		if (isUiZoomPreference(value)) ls.set('uiZoom', value);
	}

	function setDisplayDensity(value: string): void {
		if (isDisplayDensityPreference(value)) ls.set('displayDensity', value);
	}

	function setChatMaxWidth(value: string) {
		if (isChatMaxWidth(value)) {
			ls.set('chatMaxWidth', value);
		}
	}

	function setUserMessageAlignment(value: string): void {
		if (isUserMessageAlignment(value)) ls.set('userMessageAlignment', value);
	}

	function setInlineImageThumbnailSize(value: string): void {
		if (isInlineImageThumbnailSize(value)) ls.set('inlineImageThumbnailSize', value);
	}

	function setInlineMermaidThumbnailSize(value: string): void {
		if (isInlineMermaidThumbnailSize(value)) ls.set('inlineMermaidThumbnailSize', value);
	}
</script>

{#snippet settingRow(label: string, checked: boolean, onToggle: () => void, description?: string)}
	<div class="flex items-center justify-between gap-4 py-2">
		<div class="min-w-0">
			<div class="text-sm font-medium text-foreground">{label}</div>
			{#if description}
				<div class="mt-0.5 text-xs text-muted-foreground">{description}</div>
			{/if}
		</div>
		<Switch {checked} onCheckedChange={onToggle} aria-label={label} />
	</div>
{/snippet}

<div class="space-y-4">
	<ThemeSettingsCard />

	<div>
		<div class="border-t border-border">
			<div
				class="flex flex-col gap-2 py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
			>
				<div class="min-w-0">
					<label class="text-sm font-medium text-foreground" for="local-language">
						{m.settings_language()}
					</label>
					<p class="mt-0.5 text-xs text-muted-foreground">{m.settings_language_description()}</p>
				</div>
				<LanguageSelect id="local-language" class="w-full sm:w-52 sm:shrink-0" />
			</div>
			<div class="flex flex-wrap items-center justify-between gap-2 border-t border-border py-3">
				<label class="text-sm font-medium" for="local-appearance">{m.settings_ui_style()}</label>
				<select
					id="local-appearance"
					class="select-native w-full sm:w-52"
					value={ls.terminalAppearance ? 'terminal' : 'default'}
					onchange={(event) =>
						ls.set('terminalAppearance', event.currentTarget.value === 'terminal')}
				>
					<option value="default">{m.settings_appearance_default()}</option>
					<option value="terminal">{m.settings_appearance_terminal()}</option>
				</select>
			</div>
			<div
				class="flex flex-col gap-2 border-t border-border py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
			>
				<div class="min-w-0">
					<label class="text-sm font-medium text-foreground" for="local-ui-zoom">
						{m.settings_ui_zoom()}
					</label>
					<p class="mt-0.5 text-xs text-muted-foreground">
						{m.settings_ui_zoom_description()}
					</p>
				</div>
				<select
					id="local-ui-zoom"
					class="select-native w-full sm:w-52 sm:shrink-0"
					value={ls.uiZoom}
					onchange={(event) => setUiZoom(event.currentTarget.value)}
				>
					{#each UI_ZOOM_OPTIONS as option (option)}
						<option value={option}
							>{option === DEFAULT_UI_ZOOM
								? `${option}% (${m.settings_appearance_default()})`
								: `${option}%`}</option
						>
					{/each}
				</select>
			</div>
			<div
				class="flex flex-col gap-2 border-t border-border py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
			>
				<div class="min-w-0">
					<label class="text-sm font-medium text-foreground" for="local-display-density">
						{m.settings_display_density()}
					</label>
					<p class="mt-0.5 text-xs text-muted-foreground">
						{m.settings_display_density_description()}
					</p>
				</div>
				<select
					id="local-display-density"
					class="select-native w-full sm:w-52 sm:shrink-0"
					value={ls.displayDensity}
					onchange={(event) => setDisplayDensity(event.currentTarget.value)}
				>
					{#each DISPLAY_DENSITY_OPTIONS as option (option)}
						<option value={option}>{displayDensityLabels[option]()}</option>
					{/each}
				</select>
			</div>
			<TypographySettings />
			<h3 class="pt-4 pb-2 text-sm font-semibold">{m.settings_layout()}</h3>
			{@render settingRow(m.settings_model_controls_left(), ls.modelControlsLeft, () =>
				ls.toggle('modelControlsLeft'),
			)}
			{@render settingRow(m.settings_highlight_active_window(), ls.highlightActiveWindow, () =>
				ls.toggle('highlightActiveWindow'),
			)}
			<Button
				variant="outline"
				class="my-2 min-h-11"
				aria-haspopup="dialog"
				onclick={onConfigureSidebar}
			>
				{m.sidebar_display_configure()}
			</Button>
		</div>
		<div
			class="flex flex-col gap-2 border-t border-border py-2 sm:flex-row sm:items-center sm:justify-between sm:gap-4"
		>
			<div class="min-w-0">
				<label class="text-sm font-medium text-foreground" for="local-workspace-titlebar-size">
					{m.settings_workspace_titlebar_size()}
				</label>
				<p class="mt-0.5 text-xs text-muted-foreground">
					{m.settings_workspace_titlebar_size_description()}
				</p>
			</div>
			<div class="flex shrink-0 items-center gap-2">
				<input
					id="local-workspace-titlebar-size"
					type="range"
					min={WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MIN_PX}
					max={WORKSPACE_WINDOW_TITLEBAR_HEIGHT_DELTA_MAX_PX}
					step="1"
					value={ls.workspaceWindowTitlebarHeightDeltaPx}
					oninput={(event) =>
						ls.set('workspaceWindowTitlebarHeightDeltaPx', event.currentTarget.valueAsNumber)}
					class="min-w-0 flex-1 accent-primary sm:w-28 sm:flex-none"
				/>
				<output
					for="local-workspace-titlebar-size"
					class="w-12 text-right text-sm tabular-nums text-foreground"
				>
					{ls.workspaceWindowTitlebarHeightDeltaPx > 0
						? '+'
						: ''}{ls.workspaceWindowTitlebarHeightDeltaPx} px
				</output>
			</div>
		</div>
		<div class="flex items-center justify-between gap-4 border-t border-border py-2">
			<div class="text-sm font-medium text-foreground">{m.settings_chat_max_width()}</div>
			<select
				class="select-native"
				aria-label={m.settings_chat_max_width()}
				value={ls.chatMaxWidth}
				onchange={(event) => setChatMaxWidth((event.currentTarget as HTMLSelectElement).value)}
			>
				{#each chatMaxWidthOptions as option (option.value)}
					<option value={option.value}>{option.label()}</option>
				{/each}
			</select>
		</div>
		{@render settingRow(m.settings_auto_hide_chat_scrollbar(), ls.autoHideChatScrollbar, () =>
			ls.toggle('autoHideChatScrollbar'),
		)}
		<div class="flex flex-col gap-2 py-2 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
			<label class="min-w-0 text-sm font-medium text-foreground" for="local-user-message-alignment">
				{m.settings_user_message_alignment()}
			</label>
			<select
				id="local-user-message-alignment"
				class="select-native w-full sm:w-auto sm:shrink-0"
				value={ls.userMessageAlignment}
				onchange={(event) => setUserMessageAlignment(event.currentTarget.value)}
			>
				{#each USER_MESSAGE_ALIGNMENT_VALUES as alignment (alignment)}
					<option value={alignment}>{userMessageAlignmentLabels[alignment]()}</option>
				{/each}
			</select>
		</div>
		<div class="flex flex-col gap-2 py-2 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
			<label class="min-w-0 text-sm font-medium text-foreground" for="local-inline-image-size">
				{m.settings_inline_image_thumbnail_size()}
			</label>
			<select
				id="local-inline-image-size"
				class="select-native w-full sm:w-auto sm:shrink-0"
				value={ls.inlineImageThumbnailSize}
				onchange={(event) => setInlineImageThumbnailSize(event.currentTarget.value)}
			>
				{#each INLINE_IMAGE_THUMBNAIL_SIZE_VALUES as size (size)}
					<option value={size}>{inlineImageThumbnailSizeLabels[size]()}</option>
				{/each}
			</select>
		</div>

		<div class="flex flex-col gap-2 py-2 sm:flex-row sm:items-center sm:justify-between sm:gap-4">
			<label class="min-w-0 text-sm font-medium text-foreground" for="local-inline-mermaid-size">
				{m.settings_inline_mermaid_thumbnail_size()}
			</label>
			<select
				id="local-inline-mermaid-size"
				class="select-native w-full sm:w-auto sm:shrink-0"
				value={ls.inlineMermaidThumbnailSize}
				onchange={(event) => setInlineMermaidThumbnailSize(event.currentTarget.value)}
			>
				{#each INLINE_MERMAID_THUMBNAIL_SIZE_VALUES as size (size)}
					<option value={size}>{inlineMermaidThumbnailSizeLabels[size]()}</option>
				{/each}
			</select>
		</div>

		{@render settingRow(
			m.settings_overlay_backdrop_effects(),
			ls.overlayBackdropEffects,
			() => ls.toggle('overlayBackdropEffects'),
			m.settings_overlay_backdrop_effects_description(),
		)}

		{@render settingRow(m.settings_chat_reduce_motion(), ls.reduceMotion, () =>
			ls.toggle('reduceMotion'),
		)}
		<section class="mt-4 border-t border-border pt-3" aria-label={m.settings_composer_status_bar()}>
			<h3 class="pb-2 text-sm font-semibold">{m.settings_composer_status_bar()}</h3>
			<h4 class="pt-3 pb-1 text-sm font-medium text-muted-foreground">
				{m.settings_composer_status_bar_items()}
			</h4>
			{@render settingRow(
				m.settings_composer_status_bar_project_path(),
				ls.composerStatusBarProjectPath,
				() => ls.toggle('composerStatusBarProjectPath'),
			)}
			{@render settingRow(
				m.settings_composer_status_bar_git_branch(),
				ls.composerStatusBarGitBranch,
				() => ls.toggle('composerStatusBarGitBranch'),
			)}
			{@render settingRow(m.settings_composer_status_bar_commit(), ls.composerStatusBarCommit, () =>
				ls.toggle('composerStatusBarCommit'),
			)}
			{@render settingRow(
				m.settings_always_show_scheduled_tasks(),
				ls.composerStatusBarAlwaysShowScheduledTasks,
				() => ls.toggle('composerStatusBarAlwaysShowScheduledTasks'),
			)}
		</section>
		<section class="mt-4 border-t border-border pt-3" aria-label={m.settings_mobile_navigation()}>
			<h3 class="text-sm font-semibold">{m.settings_mobile_navigation()}</h3>
			<p class="mt-0.5 pb-1 text-xs text-muted-foreground">
				{m.settings_mobile_navigation_description()}
			</p>
			{#each MOBILE_NAVIGATION_EXTRA_VALUES as extra (extra)}
				{@const shown = ls.mobileNavigationExtras.includes(extra)}
				{@render settingRow(MOBILE_NAVIGATION_EXTRA_LABELS[extra](), shown, () =>
					ls.setMobileNavigationExtraShown(extra, !shown),
				)}
			{/each}
		</section>
	</div>
</div>
