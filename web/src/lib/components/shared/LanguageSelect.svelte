<script lang="ts">
	import {
		AUTOMATIC_LANGUAGE,
		LANGUAGE_NAMES,
		appliedLanguage,
		changeLanguage,
		savedLanguage,
	} from '$lib/i18n/language';
	import * as m from '$lib/paraglide/messages.js';
	import { locales } from '$lib/paraglide/runtime.js';
	import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';

	let {
		id,
		class: className = '',
		'aria-label': ariaLabel,
	}: { id: string; class?: string; 'aria-label'?: string } = $props();

	const applied = appliedLanguage();
	let saved = $state(savedLanguage());
	let error = $state<string | null>(null);

	$effect(() => {
		const sync = (event: StorageEvent) => {
			if (event.key === null || event.key === LOCAL_STORAGE_KEYS.language) {
				saved = savedLanguage();
			}
		};
		window.addEventListener('storage', sync);
		return () => window.removeEventListener('storage', sync);
	});

	function handleChange(event: Event & { currentTarget: HTMLSelectElement }): void {
		const select = event.currentTarget;
		error = null;
		const kept = changeLanguage(select.value);
		saved = savedLanguage();
		select.value = saved;
		if (!kept) error = m.settings_language_save_failed();
	}
</script>

<div class="flex min-w-0 flex-col gap-1 {className}">
	<select
		{id}
		class="select-native w-full"
		aria-label={ariaLabel}
		value={saved}
		onchange={handleChange}
	>
		<option value={AUTOMATIC_LANGUAGE}>{m.settings_language_automatic()}</option>
		{#each locales as locale (locale)}
			<option value={locale} lang={locale}>{LANGUAGE_NAMES[locale]}</option>
		{/each}
	</select>
	{#if saved !== applied}
		<p class="flex flex-wrap items-center gap-x-1 text-xs text-muted-foreground">
			<span>{m.settings_language_reload_needed()}</span>
			<button
				type="button"
				class="underline underline-offset-2 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				onclick={() => window.location.reload()}
			>
				{m.settings_language_reload()}
			</button>
		</p>
	{/if}
	{#if error}
		<p role="alert" class="text-xs text-destructive">{error}</p>
	{/if}
</div>
