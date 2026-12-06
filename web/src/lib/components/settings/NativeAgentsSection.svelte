<script lang="ts" module>
	// First-party vendor CLIs whose vendor-account sign-in Garcon drives in-app.
	export const NATIVE_AGENT_IDS = ['claude', 'codex', 'antigravity'] as const;
</script>

<script lang="ts">
	import { nativeSourceLabelFor } from '$lib/agents/agent-labels';
	import AgentCard from './AgentCard.svelte';
	import type { SettingsAuthState } from './settings-auth-state.svelte.js';

	export type NativeAgentsAuth = Pick<
		SettingsAuthState,
		'authFor' | 'readinessFor' | 'deviceAuthFor' | 'isLoginPending' | 'handleLogin' | 'completeLogin'
	>;

	let { settingsAuth }: { settingsAuth: NativeAgentsAuth } = $props();

	let openByAgent = $state<Record<string, boolean>>({});
</script>

{#each NATIVE_AGENT_IDS as agentId (agentId)}
	<AgentCard
		{agentId}
		agentName={nativeSourceLabelFor(agentId)}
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
