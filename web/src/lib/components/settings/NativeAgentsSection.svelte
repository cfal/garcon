<script lang="ts">
	import { NATIVE_AGENT_IDS, type ProxyAgentId } from '$shared/provider-proxy';
	import { nativeSourceLabelFor } from '$lib/agents/agent-labels';
	import type { ProxyTarget } from './ProviderProxyDialog.svelte';
	import AgentCard from './AgentCard.svelte';
	import type { SettingsAuthState } from './settings-auth-state.svelte.js';

	export type NativeAgentsAuth = Pick<
		SettingsAuthState,
		'authFor' | 'readinessFor' | 'deviceAuthFor' | 'isLoginPending' | 'handleLogin' | 'completeLogin'
	>;

	let { settingsAuth, proxyFor, offline = false }: {
		settingsAuth: NativeAgentsAuth;
		proxyFor?: (agent: ProxyAgentId, name: string) => ProxyTarget | null;
		offline?: boolean;
	} = $props();

	let openByAgent = $state<Record<string, boolean>>({});
</script>

{#each NATIVE_AGENT_IDS as agentId (agentId)}
	{@const agentName = nativeSourceLabelFor(agentId)}
	<AgentCard
		{agentId}
		{offline}
		proxyPlacement="details"
		proxy={proxyFor?.(agentId, agentName)}
		{agentName}
		auth={settingsAuth.authFor(agentId)}
		readiness={settingsAuth.readinessFor(agentId)}
		deviceAuth={settingsAuth.deviceAuthFor(agentId)}
		pending={settingsAuth.isLoginPending(agentId)}
		open={openByAgent[agentId] ?? false}
		onOpenChange={(open) => {
			openByAgent[agentId] = open;
		}}
		onLogin={() => settingsAuth.handleLogin(agentId)}
		onCompleteLogin={(code) => {
			void settingsAuth.completeLogin(agentId, code);
		}}
	/>
{/each}
