<script lang="ts">
	import { goto } from '$app/navigation';
	import { appPath } from '$lib/deployment/paths';
	import { page } from '$app/state';
	import Languages from '@lucide/svelte/icons/languages';
	import SignInForm from '$lib/components/auth/SignInForm.svelte';
	import LanguageSelect from '$lib/components/shared/LanguageSelect.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { safeLoginReturnTo } from './login-return-to';
</script>

<div class="flex h-dvh overflow-y-auto bg-background px-4 py-8">
	<div class="m-auto w-full max-w-md rounded-lg border border-border bg-card p-6 shadow-lg">
		<div class="mb-3 flex items-start justify-between gap-2">
			<h1 class="text-xl font-semibold text-foreground">{m.auth_login_title()}</h1>
			<div class="mt-1.25 flex shrink-0 items-start gap-2 text-muted-foreground">
				<Languages class="mt-2 size-4 shrink-0 max-[23rem]:hidden" aria-hidden="true" />
				<LanguageSelect id="auth-language" class="w-32" aria-label={m.settings_language()} />
			</div>
		</div>
		{#if page.url.searchParams.get('loggedOut') === 'unconfirmed'}
			<p role="alert" class="mb-4 text-sm text-destructive">{m.auth_logout_unconfirmed()}</p>
		{:else if page.url.searchParams.get('loggedOut') === 'confirmed'}
			<p role="status" class="mb-4 text-sm text-muted-foreground">{m.auth_logout_confirmed()}</p>
		{:else if page.url.searchParams.get('loggedOut') === 'peer'}
			<p role="status" class="mb-4 text-sm text-muted-foreground">{m.auth_logout_peer()}</p>
		{/if}
		{#if page.url.searchParams.get('cleanup') === 'incomplete'}
			<p role="alert" class="mb-4 text-sm text-destructive">{m.auth_logout_cleanup_incomplete()}</p>
		{/if}
		<SignInForm
			onSuccess={() => goto(appPath(safeLoginReturnTo(page.url.searchParams.get('returnTo'))))}
		/>
	</div>
</div>
