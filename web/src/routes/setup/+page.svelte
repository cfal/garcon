<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import SetupLanguage from '$lib/components/auth/SetupLanguage.svelte';
	import { Button } from '$lib/components/ui/button/index.js';
	import { Input } from '$lib/components/ui/input/index.js';
	import { getAuth } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import Shield from '@lucide/svelte/icons/shield';
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';

	const auth = getAuth();
	const accountStep = `${resolve('/setup')}?step=account`;
	const onAccountStep = $derived(page.url.searchParams.get('step') === 'account');

	let username = $state('');
	let password = $state('');
	let confirmPassword = $state('');
	let isSubmitting = $state(false);
	let error = $state('');
	let showPassword = $state(false);
	let showConfirmPassword = $state(false);

	async function handleSubmit(e: SubmitEvent) {
		e.preventDefault();
		error = '';

		if (password !== confirmPassword) {
			error = m.auth_setup_errors_password_mismatch();
			return;
		}

		const trimmedUsername = username.trim();
		if (trimmedUsername.length < 1) {
			error = m.auth_setup_errors_username_required();
			return;
		}

		if (trimmedUsername.length > 64) {
			error = m.auth_setup_errors_username_too_long();
			return;
		}

		if (password.length < 8) {
			error = m.auth_setup_errors_password_too_short();
			return;
		}

		if (password.length > 128) {
			error = m.auth_setup_errors_password_too_long();
			return;
		}

		isSubmitting = true;
		const result = await auth.register(trimmedUsername, password);
		if (!result.success) {
			error = result.error || m.auth_setup_errors_registration_failed();
		} else {
			goto(resolve('/'));
		}
		isSubmitting = false;
	}
</script>

{#key onAccountStep}
	<div class="relative flex h-dvh overflow-y-auto bg-background px-4 py-8">
		<div
			class="pointer-events-none absolute inset-0 bg-[radial-gradient(circle_at_50%_0%,hsl(var(--primary)/0.08),transparent_42%)]"
		></div>

		<div
			class="relative m-auto w-full max-w-lg overflow-hidden rounded-lg border border-border bg-background shadow-lg"
		>
			{#if onAccountStep}
				<div class="border-b border-border px-6 py-4">
					<div
						class="inline-flex items-center gap-2 rounded-md border border-border bg-muted px-2.5 py-1 text-xs font-medium text-muted-foreground"
					>
						<Shield class="size-3.5" />
						{m.auth_setup_badge()}
					</div>
					<h1 class="mt-3 text-xl font-semibold text-foreground">
						{m.settings_tab_authentication()}
					</h1>
					<p class="mt-1 text-sm text-muted-foreground">
						{m.auth_setup_internet_exposure_notice()}
					</p>
					<p class="mt-2 text-sm text-muted-foreground">
						{m.auth_setup_disable_auth_hint()}
					</p>
				</div>

				<div class="px-6 py-5">
					<form onsubmit={handleSubmit} class="space-y-4">
						<div>
							<label for="username" class="mb-1 block text-sm font-medium text-foreground">
								{m.auth_login_username()}
							</label>
							<Input
								type="text"
								id="username"
								bind:value={username}
								placeholder={m.auth_login_placeholders_username()}
								autocomplete="username"
								autocapitalize="none"
								spellcheck="false"
								required
								disabled={isSubmitting}
							/>
						</div>

						<div>
							<label for="password" class="mb-1 block text-sm font-medium text-foreground">
								{m.auth_login_password()}
							</label>
							<div class="relative">
								<Input
									type={showPassword ? 'text' : 'password'}
									id="password"
									bind:value={password}
									placeholder={m.auth_login_placeholders_password()}
									autocomplete="new-password"
									required
									disabled={isSubmitting}
									class="pr-10"
								/>
								<Button
									type="button"
									variant="ghost"
									size="icon"
									class="absolute right-0 top-0 h-full px-3 text-muted-foreground hover:text-foreground"
									onclick={() => (showPassword = !showPassword)}
									aria-label={showPassword ? m.auth_password_hide() : m.auth_password_show()}
								>
									{#if showPassword}
										<EyeOff class="size-4" />
									{:else}
										<Eye class="size-4" />
									{/if}
								</Button>
							</div>
						</div>

						<div>
							<label for="confirmPassword" class="mb-1 block text-sm font-medium text-foreground">
								{m.auth_setup_confirm_password()}
							</label>
							<div class="relative">
								<Input
									type={showConfirmPassword ? 'text' : 'password'}
									id="confirmPassword"
									bind:value={confirmPassword}
									placeholder={m.auth_setup_confirm_password_placeholder()}
									autocomplete="new-password"
									required
									disabled={isSubmitting}
									class="pr-10"
								/>
								<Button
									type="button"
									variant="ghost"
									size="icon"
									class="absolute right-0 top-0 h-full px-3 text-muted-foreground hover:text-foreground"
									onclick={() => (showConfirmPassword = !showConfirmPassword)}
									aria-label={showConfirmPassword ? m.auth_password_hide() : m.auth_password_show()}
								>
									{#if showConfirmPassword}
										<EyeOff class="size-4" />
									{:else}
										<Eye class="size-4" />
									{/if}
								</Button>
							</div>
						</div>

						{#if error}
							<div class="rounded-md border border-status-error-border bg-status-error p-3">
								<p class="text-sm text-status-error-foreground">{error}</p>
							</div>
						{/if}

						<div class="flex gap-3 pt-2">
							<Button
								type="button"
								variant="ghost"
								disabled={isSubmitting}
								onclick={() => goto(resolve('/setup'))}
							>
								{m.onboarding_back()}
							</Button>
							<Button type="submit" class="min-w-0 flex-1" disabled={isSubmitting}>
								{isSubmitting ? m.auth_setup_setting_up() : m.auth_setup_create_account()}
							</Button>
						</div>
					</form>
				</div>
			{:else}
				<SetupLanguage next={accountStep} />
			{/if}
		</div>
	</div>
{/key}
