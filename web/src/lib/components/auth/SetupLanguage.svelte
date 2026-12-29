<script lang="ts">
	import Check from '@lucide/svelte/icons/check';
	import { goto } from '$app/navigation';
	import GarconMark from '$lib/components/shared/GarconMark.svelte';
	import { Button } from '$lib/components/ui/button/index.js';
	import {
		AUTOMATIC_LANGUAGE,
		LANGUAGE_NAMES,
		appliedLanguage,
		resolveLanguage,
		saveLanguage,
		savedLanguage,
		type LanguagePreference,
	} from '$lib/i18n/language';
	import * as m from '$lib/paraglide/messages.js';
	import { locales } from '$lib/paraglide/runtime.js';

	let { next }: { next: string } = $props();

	const preferences: readonly LanguagePreference[] = [AUTOMATIC_LANGUAGE, ...locales];
	const detected = resolveLanguage(AUTOMATIC_LANGUAGE, navigator.languages).locale;
	let selected = $state(savedLanguage());
	let saveFailed = $state(false);
	const locale = $derived(selected === AUTOMATIC_LANGUAGE ? detected : selected);

	function submit(event: SubmitEvent): void {
		event.preventDefault();
		saveFailed = !saveLanguage(selected);
		if (saveFailed) return;
		if (selected === appliedLanguage()) void goto(next);
		else window.location.assign(next);
	}
</script>

<form onsubmit={submit} class="px-6 py-6 sm:py-10" lang={locale}>
	<GarconMark class="mx-auto size-16 rounded-[20%] shadow-md ring-1 ring-border sm:size-20" />
	<h1
		class="mt-4 text-center text-xl font-semibold tracking-tight text-balance text-foreground sm:mt-5 sm:text-2xl"
	>
		{m.auth_setup_title({}, { locale })}
	</h1>
	<div class="mx-auto mt-5 max-w-sm sm:mt-7">
		<fieldset>
			<legend class="mb-2 text-sm font-medium text-muted-foreground">
				{m.settings_language({}, { locale })}
			</legend>
			<div class="space-y-0.5 rounded-lg border border-border bg-card p-1">
				{#each preferences as preference (preference)}
					<label
						class="group flex min-h-11 cursor-pointer items-center gap-3 rounded-md px-3 text-sm text-foreground transition-colors hover:bg-accent has-checked:bg-primary has-checked:text-primary-foreground has-focus-visible:ring-2 has-focus-visible:ring-ring has-focus-visible:ring-offset-1 has-focus-visible:ring-offset-background sm:min-h-9"
					>
						<input
							type="radio"
							class="sr-only"
							name="language"
							value={preference}
							bind:group={selected}
						/>
						{#if preference === AUTOMATIC_LANGUAGE}
							<span>{m.settings_language_automatic({}, { locale })}</span>
							<span
								class="ml-auto text-muted-foreground group-has-checked:text-primary-foreground"
								lang={detected}>{LANGUAGE_NAMES[detected]}</span
							>
						{:else}
							<span class="mr-auto" lang={preference}>{LANGUAGE_NAMES[preference]}</span>
						{/if}
						<Check class="invisible size-4 shrink-0 group-has-checked:visible" aria-hidden="true" />
					</label>
				{/each}
			</div>
		</fieldset>
		{#if saveFailed}
			<p role="alert" class="mt-3 text-sm text-destructive">
				{m.settings_language_save_failed({}, { locale })}
			</p>
		{/if}
		<Button type="submit" class="mt-5 w-full sm:mt-6"
			>{m.onboarding_continue({}, { locale })}</Button
		>
	</div>
</form>
