<script lang="ts">
	import ProviderProxyDialog, { type ProxyTarget } from './ProviderProxyDialog.svelte';
	import { onDestroy } from 'svelte';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { agentProviderStyle } from '$lib/agents/agent-provider-style';
	import { Badge } from '$lib/components/ui/badge/index.js';
	import { Button } from '$lib/components/ui/button/index.js';
	import * as Collapsible from '$lib/components/ui/collapsible/index.js';
	import ChevronDownIcon from '@lucide/svelte/icons/chevron-down';
	import LogInIcon from '@lucide/svelte/icons/log-in';
	import ExternalLinkIcon from '@lucide/svelte/icons/external-link';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import CheckIcon from '@lucide/svelte/icons/check';
	import LoaderIcon from '@lucide/svelte/icons/loader';
	import MessageSlot from '$lib/components/shared/MessageSlot.svelte';
	import * as m from '$lib/paraglide/messages.js';
	import type { DeviceAuthInfo, AgentReadiness } from '$lib/api/agents.js';
	import type { AuthStatus } from './settings-auth-state.svelte.js';

	type AgentId = string;

	let {
		proxy,
		proxyPlacement = 'header',
		offline = false,
		agentId,
		agentName,
		auth,
		open = false,
		onOpenChange,
		onLogin = () => undefined,
		onCompleteLogin = () => undefined,
		cliOnly = false,
		loginCommand = `${agentName.toLowerCase()} login`,
		deviceAuth = undefined,
		pending = false,
		readiness = undefined,
	}: {
		proxy?: ProxyTarget | null;
		proxyPlacement?: 'header' | 'details';
		offline?: boolean;
		agentId: AgentId;
		agentName: string;
		auth: AuthStatus;
		open?: boolean;
		onOpenChange?: (open: boolean) => void;
		onLogin?: () => void | Promise<void>;
		onCompleteLogin?: (code: string) => void;
		cliOnly?: boolean;
		loginCommand?: string;
		deviceAuth?: DeviceAuthInfo;
		pending?: boolean;
		readiness?: AgentReadiness;
	} = $props();

	let copiedCode = $state<string>();
	let authCode = $state('');
	let hadDeviceAuth = false;
	let copyTimer: ReturnType<typeof setTimeout> | undefined;
	let copyVersion = 0;
	onDestroy(() => {
		copyVersion += 1;
		clearTimeout(copyTimer);
	});

	$effect(() => {
		const hasDeviceAuth = deviceAuth !== undefined;
		if (hasDeviceAuth && !hadDeviceAuth) onOpenChange?.(true);
		if (!hasDeviceAuth && hadDeviceAuth) authCode = '';
		hadDeviceAuth = hasDeviceAuth;
	});

	async function copyDeviceCode() {
		const code = deviceAuth?.code;
		if (!code) return;
		const version = ++copyVersion;
		const isCurrent = () => version === copyVersion && deviceAuth?.code === code;
		clearTimeout(copyTimer);
		copiedCode = undefined;
		const container = document.activeElement?.closest('[role=dialog]') ?? undefined;
		if (!(await copyToClipboard(code, container, isCurrent)) || !isCurrent()) return;
		copiedCode = code;
		copyTimer = setTimeout(() => { copiedCode = undefined; }, 2_000);
	}

	function submitAuthCode() {
		const trimmed = authCode.trim();
		if (pending || !trimmed) return;
		onCompleteLogin(trimmed);
	}

	function handleAuthCodeKeydown(event: KeyboardEvent) {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key !== 'Enter') return;
		event.preventDefault();
		submitAuthCode();
	}

	const borderColorClass = $derived(agentProviderStyle(agentId)?.leftBorderClass ?? 'border-l-border');

	let isReady = $derived(auth.authenticated || readiness?.ready === true);
	let readyLabel = $derived(
		auth.authenticated ? auth.label || m.settings_agents_auth_status_connected() : m.settings_agents_ready(),
	);
	const showAuth = $derived(
		!offline && !auth.loading && !(auth.authenticated && !auth.canReauth && !cliOnly),
	);
	const detailsProxy = $derived(proxyPlacement === 'details' ? proxy : undefined);
	const expandable = $derived(showAuth || detailsProxy !== undefined);
</script>

{#snippet agentStatus()}
	<span class="break-words font-medium text-foreground">{agentName}</span>
	{#if !offline && auth.loading}
		<Badge variant="secondary" class="text-xs">{m.settings_agents_auth_status_checking()}</Badge>
	{:else if !offline && isReady}
		<Badge
			class="max-w-full whitespace-normal break-words text-xs bg-status-success text-status-success-foreground border-status-success-border"
		>
			{readyLabel}
		</Badge>
	{:else if showAuth}
		<Badge class="text-xs bg-status-neutral text-status-neutral-foreground border-status-neutral-border">
			{m.settings_agents_auth_status_disconnected()}
		</Badge>
	{/if}
{/snippet}

<Collapsible.Root
	{open}
	{onOpenChange}
	class="border border-border rounded-lg overflow-hidden border-l-4 {borderColorClass}"
>
	<div class="flex flex-wrap items-center gap-3 px-4 py-3">
		{#if expandable}
			<Collapsible.Trigger class="flex min-w-0 flex-1 flex-wrap items-center gap-2 text-left cursor-pointer">
				{@render agentStatus()}
				<ChevronDownIcon
					class="size-4 text-muted-foreground shrink-0 transition-transform duration-200 {open
						? 'rotate-180'
						: ''}"
				/>
			</Collapsible.Trigger>
		{:else}
			{@render agentStatus()}
		{/if}
		{#if proxyPlacement === 'header' && proxy !== undefined}
			<ProviderProxyDialog target={proxy} />
		{/if}

		{#if showAuth && !cliOnly && !auth.authenticated && !open && auth.canReauth && !deviceAuth}
			<Button variant="outline" size="sm" onclick={onLogin} disabled={pending}>
				{#if pending}
					<LoaderIcon class="size-3.5 mr-1.5 animate-spin" />
				{:else}
					<LogInIcon class="size-3.5 mr-1.5" />
				{/if}
				{m.settings_agents_login_button()}
			</Button>
		{/if}
	</div>

	{#if expandable}
		{#snippet authDetails()}
			<div class="border-t border-border px-4 py-3 space-y-4">
				{#if deviceAuth}
					<div class="space-y-3">
						<div class="text-sm font-medium text-foreground">
							{m.settings_agents_device_auth_title()}
						</div>

						<div class="space-y-1">
							<div class="text-xs text-muted-foreground">
								{m.settings_agents_device_auth_step1()}
							</div>
							<div class="flex items-center gap-2">
								<a
									href={deviceAuth.url}
									target="_blank"
									rel="noopener noreferrer"
									class="min-w-0 break-all text-sm text-primary underline underline-offset-2 hover:text-primary/80"
								>
									{deviceAuth.url}
								</a>
								<Button
									variant="ghost"
									size="icon-sm"
									aria-label={m.settings_agents_open_verification_link()}
									onclick={() => window.open(deviceAuth.url, '_blank', 'noopener,noreferrer')}
								>
									<ExternalLinkIcon class="size-3.5" />
								</Button>
							</div>
						</div>

						{#if deviceAuth.code}
							<div class="space-y-1">
								<div class="text-xs text-muted-foreground">
									{m.settings_agents_device_auth_step2()}
								</div>
								<div class="flex flex-wrap items-center gap-2">
									<code
										class="rounded bg-muted px-2.5 py-1 font-mono text-base font-semibold text-foreground tracking-wider"
									>
										{deviceAuth.code}
									</code>
									<Button variant="ghost" size="icon-sm" aria-label={m.chat_tool_display_copy_to_clipboard()} onclick={copyDeviceCode}>
										{#if copiedCode === deviceAuth.code}
											<CheckIcon class="size-3.5 text-status-success" />
										{:else}
											<CopyIcon class="size-3.5" />
										{/if}
									</Button>
								</div>
							</div>
						{:else if deviceAuth.needsCode}
							<div class="space-y-2">
								<div class="text-xs text-muted-foreground">
									{m.settings_agents_browser_auth_code_description()}
								</div>
								<div class="flex items-center gap-2">
									<input
										class="h-9 min-w-0 flex-1 rounded-md border border-input bg-background px-2 text-base pointer-fine:text-sm text-foreground"
										placeholder={m.settings_agents_browser_auth_code_placeholder()}
										aria-label={m.settings_agents_browser_auth_code_placeholder()}
										autocomplete="off"
										spellcheck={false}
										bind:value={authCode}
										onkeydown={handleAuthCodeKeydown}
										disabled={pending}
									/>
									<Button size="sm" onclick={submitAuthCode} disabled={pending || !authCode.trim()}>
										{#if pending}
											<LoaderIcon class="size-3.5 mr-1.5 animate-spin" />
										{/if}
										{m.settings_agents_browser_auth_submit_button()}
									</Button>
								</div>
								{#if pending}
									<div role="status" class="text-xs text-muted-foreground">
										{m.settings_agents_browser_auth_completing()}
									</div>
								{/if}
							</div>
						{/if}

						{#if !deviceAuth.needsCode}
							<div class="flex items-center gap-2 text-xs text-muted-foreground">
								<LoaderIcon class="size-3.5 animate-spin" />
								{m.settings_agents_device_auth_waiting()}
							</div>
						{/if}
					</div>
				{:else if cliOnly}
					<div class="text-xs text-muted-foreground">
						{#if auth.authenticated}
							<MessageSlot message={(command) => m.settings_agent_cli_switch({ command })}>
								<code class="rounded bg-muted px-1 py-0.5 font-mono text-foreground">{loginCommand}</code>
							</MessageSlot>
						{:else}
							<MessageSlot message={(command) => m.settings_agent_cli_login({ command })}>
								<code class="rounded bg-muted px-1 py-0.5 font-mono text-foreground">{loginCommand}</code>
							</MessageSlot>
						{/if}
					</div>
				{:else if auth.canReauth}
					<div class="flex flex-wrap items-center justify-between gap-3">
						<div class="min-w-0 flex-1">
							<div class="text-sm font-medium text-foreground">
								{auth.authenticated
									? m.settings_agents_login_re_authenticate()
									: m.settings_agents_login_title()}
							</div>
							<div class="text-xs text-muted-foreground">
								{auth.authenticated
									? m.settings_agents_login_re_auth_description()
									: m.settings_agents_login_description({ agent: agentName })}
							</div>
						</div>
						<Button
							variant={auth.authenticated ? 'outline' : 'default'}
							size="sm"
							onclick={onLogin}
							disabled={pending}
						>
							{#if pending}
								<LoaderIcon class="size-3.5 mr-1.5 animate-spin" />
							{:else}
								<LogInIcon class="size-3.5 mr-1.5" />
							{/if}
							{auth.authenticated
								? m.settings_agents_login_re_login_button()
								: m.settings_agents_login_button()}
						</Button>
					</div>
				{/if}

				{#if auth.error}
					<div role="alert" class="text-sm text-destructive">
						{m.settings_agents_error({ error: auth.error })}
					</div>
				{:else if !auth.authenticated && !deviceAuth && auth.detail}
					<p class="break-words text-sm text-muted-foreground">{auth.detail}</p>
				{/if}
			</div>
		{/snippet}

		<Collapsible.Content>
			{#if showAuth}
				{@render authDetails()}
			{/if}
			{#if detailsProxy !== undefined}
				<div class="flex justify-end px-4 pb-3" class:pt-3={!showAuth}>
					<ProviderProxyDialog target={detailsProxy} />
				</div>
			{/if}
		</Collapsible.Content>
	{/if}
</Collapsible.Root>
