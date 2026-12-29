<script lang="ts">
	import { goto } from '$app/navigation';
	import { appPath } from '$lib/deployment/paths';
	import { page } from '$app/state';
	import LanguageMenu from '$lib/components/auth/LanguageMenu.svelte';
	import SignInForm from '$lib/components/auth/SignInForm.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import { safeLoginReturnTo } from './login-return-to';

	let languageSaveFailed = $state(false);
</script>

<div class="flex h-dvh overflow-y-auto bg-background px-4 py-8">
	<div class="m-auto w-full max-w-md rounded-lg border border-border bg-card p-6 shadow-lg">
		<div class="mb-4 flex items-center justify-between gap-2">
			<h1 class="text-xl font-semibold text-foreground">{m.auth_login_title()}</h1>
			<LanguageMenu class="-my-1 -me-2" onSave={(saved) => (languageSaveFailed = !saved)} />
		</div>
		{#if languageSaveFailed}
			<p role="alert" class="mb-4 text-sm text-destructive">{m.settings_language_save_failed()}</p>
		{/if}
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
