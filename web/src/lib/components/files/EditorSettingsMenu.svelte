<script lang="ts">
	import { fontSizeLabel, typographySizeLabel } from '$lib/components/shared/typography-labels.js';
	import {
		DropdownMenu,
		DropdownMenuTrigger,
		DropdownMenuContent,
		DropdownMenuCheckboxItem,
		DropdownMenuSeparator,
		DropdownMenuSub,
		DropdownMenuSubTrigger,
		DropdownMenuSubContent,
		DropdownMenuRadioGroup,
		DropdownMenuRadioItem,
	} from '$lib/components/ui/dropdown-menu';
	import Settings from '@lucide/svelte/icons/settings';
	import { MediaQuery } from 'svelte/reactivity';
	import { getLocalSettings } from '$lib/context';
	import { TYPOGRAPHY_SIZE_OPTIONS, parseFontSizePreference } from '$lib/theme/typography.js';
	import * as m from '$lib/paraglide/messages.js';

	let { text = false }: { text?: boolean } = $props();
	const localSettings = getLocalSettings();
	const wordWrap = $derived(text ? 'textEditorWordWrap' : 'codeEditorWordWrap');
	const lineNumbers = $derived(text ? 'textEditorLineNumbers' : 'codeEditorLineNumbers');
	const narrow = new MediaQuery('(max-width: 640px)');
	let trigger = $state<HTMLElement | null>(null);
</script>

<DropdownMenu>
	<DropdownMenuTrigger
		bind:ref={trigger}
		class="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
		aria-label={m.editor_settings_button_label()}
		title={m.editor_settings_button_label()}
	>
		<Settings class="size-4" />
	</DropdownMenuTrigger>
	<DropdownMenuContent class="w-56" align="end" getFocusReturnTarget={() => trigger}>
		<DropdownMenuSub>
			<DropdownMenuSubTrigger>
				<span class="flex min-w-0 flex-1 items-center justify-between gap-4">
					<span>{m.settings_appearance_settings_code_editor_font_size_label()}</span>
					<span class="text-xs text-muted-foreground"
						>{typographySizeLabel('code-editor', localSettings.codeEditorFontSize)}</span
					>
				</span>
			</DropdownMenuSubTrigger>
			<DropdownMenuSubContent
				class="w-max min-w-36 max-w-[calc(var(--app-width,100vw)-2rem)]"
				side={narrow.current ? 'bottom' : 'right'}
				align="end"
			>
				<DropdownMenuRadioGroup
					value={localSettings.codeEditorFontSize}
					onValueChange={(value) =>
						localSettings.set('codeEditorFontSize', parseFontSizePreference(value))}
				>
					{#each TYPOGRAPHY_SIZE_OPTIONS as size (size)}
						<DropdownMenuRadioItem value={size} closeOnSelect={false}
							>{fontSizeLabel(size, 'code-editor')}</DropdownMenuRadioItem
						>
					{/each}
				</DropdownMenuRadioGroup>
			</DropdownMenuSubContent>
		</DropdownMenuSub>
		<DropdownMenuSeparator />
		<DropdownMenuCheckboxItem
			checked={localSettings[wordWrap]}
			onCheckedChange={(value) => localSettings.set(wordWrap, value)}
			closeOnSelect={false}
			>{m.settings_appearance_settings_code_editor_word_wrap_label()}</DropdownMenuCheckboxItem
		>
		<DropdownMenuCheckboxItem
			checked={localSettings[lineNumbers]}
			onCheckedChange={(value) => localSettings.set(lineNumbers, value)}
			closeOnSelect={false}
			>{m.settings_appearance_settings_code_editor_line_numbers_label()}</DropdownMenuCheckboxItem
		>
		<DropdownMenuSeparator />
		<DropdownMenuCheckboxItem
			checked={localSettings.codeEditorVimMode}
			onCheckedChange={(value) => localSettings.set('codeEditorVimMode', value)}
			closeOnSelect={false}
			>{m.settings_appearance_settings_code_editor_vim_mode_label()}</DropdownMenuCheckboxItem
		>
	</DropdownMenuContent>
</DropdownMenu>
