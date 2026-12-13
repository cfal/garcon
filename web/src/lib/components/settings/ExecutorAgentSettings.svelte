<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import { untrack } from 'svelte';
	import { getApiProviders, getModelCatalog, getExecutors } from '$lib/context';
	import { nativeSourceLabelFor } from '$lib/agents/agent-labels';
	import { SettingsAuthState } from './settings-auth-state.svelte.js';
	import { SettingsCliUpdateState } from './settings-cli-update-state.svelte.js';
	import AgentCliUpdateRow from './AgentCliUpdateRow.svelte';
	import { Button } from '$lib/components/ui/button/index.js';
	import LoaderIcon from '@lucide/svelte/icons/loader';
	import RefreshCwIcon from '@lucide/svelte/icons/refresh-cw';
	import OtherAgentsSection from './OtherAgentsSection.svelte';
	import { NATIVE_AGENT_IDS, type ProxyAgentId } from '$shared/provider-proxy';
	import { getAgentProxies, updateAgentProxy, type AgentProxies } from '$lib/api/agent-proxies';
	import type { ProxyTarget } from './ProviderProxyDialog.svelte';
	import NativeAgentsSection from './NativeAgentsSection.svelte';

	let { executorId, section }: { executorId: string; section: 'native' | 'other-agents' } = $props();
	const catalog = getModelCatalog();
	const providers = getApiProviders();
	let snapshot = $state.raw<{ id: string; proxies: AgentProxies } | null>(null);

	$effect(() => {
		const id = executorId;
		const version = providers.invalidation;
		let current = true;
		void getAgentProxies(id).then(proxies => {
			if (current && version === providers.invalidation) snapshot = { id, proxies };
		}).catch(() => {
			if (current && version === providers.invalidation) snapshot = null;
		});
		return () => { current = false; };
	});

	function proxyFor(agent: ProxyAgentId, name: string): ProxyTarget | null {
		if (!snapshot || snapshot.id !== executorId) return null;
		const id = snapshot.id;
		const expected = snapshot.proxies.byAgent[agent] ?? { mode: 'inherit' };
		return {
			label: [name, executors.label(id)].join(' · '),
			kind: agent === 'opencode' ? 'opencode' : 'agent',
			policy: expected,
			async save(proxy) {
				try {
					const proxies = await updateAgentProxy(id, agent, expected, proxy);
					if (executorId === id) snapshot = { id, proxies };
				} finally {
					providers.invalidate();
				}
			},
		};
	}

	const executors = getExecutors();
	const authExecutorId = $derived(executorId);
	const settingsAuth = $derived(new SettingsAuthState(catalog.forExecutor(authExecutorId)));
	const cliUpdates = $derived(new SettingsCliUpdateState(executorId, NATIVE_AGENT_IDS));
	const authContext = $derived.by(() => {
		const executor = executors.get(executorId);
		if (!executor?.enabled || executor.availability !== 'ready') return null;
		return JSON.stringify([executor.id, executor.instanceId]);
	});
	const ready = $derived(authContext !== null);

	$effect(() => {
		const auth = settingsAuth;
		if (authContext) return untrack(() => auth.initialize());
	});

	$effect(() => {
		const updates = cliUpdates;
		if (authContext && section === 'native') return untrack(() => updates.initialize());
	});
</script>

{#if !ready}
	<p class="text-sm text-muted-foreground">{m.executors_named_unavailable({ label: executors.label(executorId) })}</p>
{/if}
{#if section === 'other-agents'}
	<OtherAgentsSection {settingsAuth} {proxyFor} offline={!ready} />
{:else}
	<div class="space-y-3">
		<NativeAgentsSection {settingsAuth} {proxyFor} offline={!ready} />
		{#if ready}
			<div class="rounded-lg border border-border divide-y divide-border">
				<div class="flex flex-wrap items-center gap-3 px-4 py-3">
					<h3 class="flex-1 font-medium text-foreground">{m.settings_cli_updates_heading()}</h3>
					<Button
						variant="outline"
						size="sm"
						onclick={() => void cliUpdates.checkForUpdates()}
						disabled={cliUpdates.checking}
					>
						{#if cliUpdates.checking}
							<LoaderIcon class="size-3.5 mr-1.5 animate-spin" />
							{m.settings_cli_update_checking()}
						{:else}
							<RefreshCwIcon class="size-3.5 mr-1.5" />
							{m.settings_cli_update_check_button()}
						{/if}
					</Button>
				</div>
				{#if cliUpdates.loadError}
					<p role="alert" class="px-4 py-3 text-sm text-destructive break-words">
						{m.settings_cli_update_error({ error: cliUpdates.loadError })}
					</p>
				{/if}
				{#if cliUpdates.loading && cliUpdates.agentIds.length === 0}
					<p role="status" class="flex items-center gap-2 px-4 py-3 text-sm text-muted-foreground">
						<LoaderIcon class="size-3.5 animate-spin" aria-hidden="true" />
						{m.settings_cli_update_checking()}
					</p>
				{/if}
				{#each cliUpdates.agentIds as agentId (agentId)}
					<AgentCliUpdateRow
						agentName={nativeSourceLabelFor(agentId)}
						status={cliUpdates.statusFor(agentId)}
						failure={cliUpdates.checkFailureFor(agentId)}
						startError={cliUpdates.startErrorFor(agentId)}
						starting={cliUpdates.isStarting(agentId)}
						onUpdate={() => void cliUpdates.startUpdate(agentId)}
					/>
				{/each}
			</div>
		{/if}
	</div>
{/if}
