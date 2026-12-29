<script lang="ts">
	import Languages from '@lucide/svelte/icons/languages';
	import { buttonVariants } from '$lib/components/ui/button/index.js';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuRadioGroup,
		DropdownMenuRadioItem,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import {
		AUTOMATIC_LANGUAGE,
		LANGUAGE_NAMES,
		LANGUAGE_PREFERENCES,
		changeLanguage,
		savedLanguage,
	} from '$lib/i18n/language';
	import * as m from '$lib/paraglide/messages.js';
	import { cn } from '$lib/utils/cn.js';

	let { class: className, onSave }: { class?: string; onSave: (saved: boolean) => void } = $props();
</script>

<DropdownMenu>
	<DropdownMenuTrigger
		class={cn(
			buttonVariants({ variant: 'ghost', size: 'icon' }),
			'text-muted-foreground data-[state=open]:bg-accent',
			className,
		)}
		aria-label={m.settings_language()}
		title={m.settings_language()}
	>
		<Languages class="size-5" aria-hidden="true" />
	</DropdownMenuTrigger>
	<DropdownMenuContent align="end">
		<DropdownMenuRadioGroup value={savedLanguage()}>
			{#each LANGUAGE_PREFERENCES as preference (preference)}
				<DropdownMenuRadioItem
					value={preference}
					class="min-h-9"
					lang={preference === AUTOMATIC_LANGUAGE ? undefined : preference}
					onSelect={() => onSave(changeLanguage(preference))}
				>
					{preference === AUTOMATIC_LANGUAGE
						? m.settings_language_automatic()
						: LANGUAGE_NAMES[preference]}
				</DropdownMenuRadioItem>
			{/each}
		</DropdownMenuRadioGroup>
	</DropdownMenuContent>
</DropdownMenu>
