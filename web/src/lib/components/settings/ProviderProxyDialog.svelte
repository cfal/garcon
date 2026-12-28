<script lang="ts" module>
	import type { ProviderProxyPolicy } from '$shared/provider-proxy';

	export interface ProxyTarget {
		label: string;
		policy: ProviderProxyPolicy;
		kind: 'agent' | 'opencode' | 'draft';
		save: (policy: ProviderProxyPolicy) => Promise<void> | void;
	}
</script>

<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import * as Select from '$lib/components/ui/select';
	import { Button } from '$lib/components/ui/button';
	import { Input } from '$lib/components/ui/input';
	import * as m from '$lib/paraglide/messages.js';
	import { DEFAULT_NO_PROXY, parseProviderProxy } from '$shared/provider-proxy';
	import { ApiError } from '$lib/api/client.js';

	let { target }: { target: ProxyTarget | null } = $props();
	const labels = $derived({
		inherit: m.settings_proxy_inherit(),
		direct: m.settings_proxy_direct(),
		custom: m.settings_proxy_custom(),
	});
	let active = $state.raw<ProxyTarget | null>(null);
	let mode = $state<ProviderProxyPolicy['mode']>('inherit');
	let httpProxy = $state('');
	let httpsProxy = $state('');
	let noProxy = $state(DEFAULT_NO_PROXY);
	let saving = $state(false);
	let error = $state('');
	const sharedService = $derived(active?.kind === 'opencode');
	const resetLabel = $derived.by(() => {
		const stored = active?.policy.mode;
		return stored && stored !== 'inherit' ? labels[stored] : null;
	});
	const draft = $derived(mode === 'custom' ? { mode, httpProxy, httpsProxy, noProxy } : { mode });
	const validation = $derived(parseProviderProxy(draft));
	const invalidField = $derived(validation.ok ? null : validation.field);
	const submission = $derived.by<ProviderProxyPolicy | null>(() => {
		if (!validation.ok || saving || error) return null;
		if (sharedService && active?.policy.mode === 'inherit') return null;
		return validation.value;
	});

	function start() {
		if (!target) return;
		active = target;
		const { policy } = target;
		const custom = policy.mode === 'custom' ? policy : undefined;
		mode = target.kind === 'opencode' ? 'inherit' : policy.mode;
		httpProxy = custom?.httpProxy ?? '';
		httpsProxy = custom?.httpsProxy ?? '';
		noProxy = custom?.noProxy ?? DEFAULT_NO_PROXY;
		error = '';
	}

	function requestClose() {
		if (!saving) active = null;
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		event.stopPropagation();
		const policy = submission;
		if (!active || !policy) return;
		saving = true;
		try {
			await active.save(policy);
			active = null;
		} catch (cause) {
			error = cause instanceof ApiError && cause.status === 409
				? m.settings_proxy_conflict() : m.settings_proxy_failed();
		} finally {
			saving = false;
		}
	}
</script>

<Button type="button" variant="outline" size="sm" class="h-auto min-h-8 max-w-full whitespace-normal py-1" onclick={start} disabled={!target}>
	{target ? m.settings_proxy_button({ mode: labels[target.policy.mode] }) : m.settings_proxy_unavailable()}
</Button>

<Dialog.Root open={active !== null} {requestClose}>
	<Dialog.Content class="max-h-[calc(var(--app-height,100dvh)*0.9)] overflow-y-auto">
		<Dialog.Header>
			<Dialog.Title>{m.settings_proxy_title()}</Dialog.Title>
			<Dialog.Description class="break-words">{active?.label}</Dialog.Description>
		</Dialog.Header>
		<form onsubmit={submit} class="grid gap-4">
			<fieldset disabled={saving} class="grid min-w-0 gap-3 text-sm">
				{#if sharedService}
					<p class="text-base">{m.settings_proxy_mode()} · {labels.inherit}</p>
				{:else}
					<Select.Root type="single" value={mode} onValueChange={(value) => {
						if (value === 'inherit' || value === 'direct' || value === 'custom') mode = value;
					}}>
						<Select.Trigger aria-label={m.settings_proxy_mode()} class="w-full text-base">
							{m.settings_proxy_mode()} · {labels[mode]}
						</Select.Trigger>
						<Select.Content>
							{#each Object.entries(labels) as [value, label] (value)}
								<Select.Item {value} {label}>{label}</Select.Item>
							{/each}
						</Select.Content>
					</Select.Root>
					{#if mode === 'custom'}
						<label for="proxy-http">{m.settings_proxy_http()}</label>
						<Input id="proxy-http" bind:value={httpProxy} aria-invalid={invalidField === 'httpProxy'} />
						<label for="proxy-https">{m.settings_proxy_https()}</label>
						<Input id="proxy-https" bind:value={httpsProxy} aria-invalid={invalidField === 'httpsProxy'} />
						<label for="proxy-bypass">{m.settings_proxy_bypass()}</label>
						<Input
							id="proxy-bypass"
							bind:value={noProxy}
							aria-invalid={invalidField === 'noProxy'}
						/>
						{#if invalidField}
							<p role="alert" class="text-destructive">{invalidField === 'noProxy' ? m.settings_proxy_list_error() : m.settings_proxy_invalid()}</p>
						{/if}
					{/if}
				{/if}
			</fieldset>
			<div class="grid gap-1 text-sm text-muted-foreground">
				{#if sharedService}
					<p>{m.settings_proxy_service()}</p>
					{#if resetLabel}
						<p>{m.settings_proxy_service_reset({ mode: resetLabel })}</p>
					{/if}
				{:else if active?.kind === 'draft'}
					<p>{m.settings_proxy_shared()}</p>
				{:else}
					<p>{m.settings_proxy_notice()}</p>
				{/if}
			</div>
			{#if error}<p role="alert" class="text-destructive">{error}</p>{/if}
			<Dialog.Footer>
				<Button type="button" variant="outline" disabled={saving} onclick={requestClose}>{m.common_cancel()}</Button>
				<Button type="submit" disabled={!submission}>
					{active?.kind === 'draft' ? m.settings_proxy_apply() : m.common_save()}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
