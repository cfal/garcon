<script lang="ts">
	import { OTHER_AGENT_IDS, type ProxyAgentId } from '$shared/provider-proxy';
	import { agentLabelFor } from '$lib/agents/agent-labels';
	import type { ProxyTarget } from './ProviderProxyDialog.svelte';
	import AgentCard from './AgentCard.svelte';
	import type { SettingsAuthState } from './settings-auth-state.svelte.js';

	export type OtherAgentsAuth = Pick<
		SettingsAuthState,
		| 'authFor'
		| 'readinessFor'
		| 'supportsAuthLogin'
		| 'deviceAuthFor'
		| 'isLoginPending'
		| 'handleLogin'
		| 'completeLogin'
	>;

	const loginCommands: Record<typeof OTHER_AGENT_IDS[number], string> = {
		amp: 'amp login',
		cursor: 'cursor-agent login',
		factory: 'droid',
		opencode: 'opencode auth login',
		pi: 'pi',
	};

	let { settingsAuth, proxyFor, offline = false }: {
		settingsAuth: OtherAgentsAuth;
		proxyFor?: (agent: ProxyAgentId, name: string) => ProxyTarget | null;
		offline?: boolean;
	} = $props();

	let openByAgent = $state<Record<string, boolean>>({});

	function isOpen(agentId: string): boolean {
		return openByAgent[agentId] ?? false;
	}

	function setOpen(agentId: string, open: boolean): void {
		openByAgent = { ...openByAgent, [agentId]: open };
	}
</script>

<section class="space-y-4">
	<div class="space-y-3">
		{#each OTHER_AGENT_IDS as agentId (agentId)}
			{@const agentName = agentLabelFor(agentId)}
			<AgentCard
				{agentId}
				{offline}
				proxy={proxyFor?.(agentId, agentName)}
				{agentName}
				auth={settingsAuth.authFor(agentId)}
				open={isOpen(agentId)}
				onOpenChange={(open) => setOpen(agentId, open)}
				cliOnly={!settingsAuth.supportsAuthLogin(agentId)}
				loginCommand={loginCommands[agentId]}
				readiness={settingsAuth.readinessFor(agentId)}
				deviceAuth={settingsAuth.deviceAuthFor(agentId)}
				pending={settingsAuth.isLoginPending(agentId)}
				onLogin={() => settingsAuth.handleLogin(agentId)}
				onCompleteLogin={(code) => {
					void settingsAuth.completeLogin(agentId, code);
				}}
			/>
		{/each}
	</div>
</section>
