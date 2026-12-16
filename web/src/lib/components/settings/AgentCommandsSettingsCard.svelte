<script lang="ts">
	import { getRemoteSettings } from '$lib/context';
	import { Switch } from '$lib/components/ui/switch';
	import WorkspaceScriptPermissionSettings from '$lib/components/permissions/WorkspaceScriptPermissionSettings.svelte';
	import type { AgentCommandSettingKey } from '$shared/settings';
	import * as m from '$lib/paraglide/messages.js';

	const GARCON_SKILLS_URL = 'https://github.com/cfal/garcon-skills';
	const remoteSettings = getRemoteSettings();
	let pendingSetting = $state<{
		key: AgentCommandSettingKey;
		enabled: boolean;
	} | null>(null);
	let saveError = $state<string | null>(null);
	let defaultsOpen = $state(false);
	let applied = $state(false);
	let commands = $derived.by(() => {
		const persisted = remoteSettings.snapshot?.features.agentCommands;
		if (!persisted || !pendingSetting) return persisted;
		return { ...persisted, [pendingSetting.key]: pendingSetting.enabled };
	});
	const switchesDisabled = $derived(pendingSetting !== null || defaultsOpen);

	async function setCommandSetting(
		key: AgentCommandSettingKey,
		enabled: boolean,
	): Promise<void> {
		if (switchesDisabled || commands?.[key] === enabled) return;
		pendingSetting = { key, enabled };
		saveError = null;
		try {
			await remoteSettings.update({
				features: { agentCommands: { [key]: enabled } },
			});
		} catch (error) {
			saveError = error instanceof Error ? error.message : m.settings_save_failed();
		} finally {
			pendingSetting = null;
		}
	}
</script>

<div class="border border-border bg-muted/50 rounded-lg px-4 py-3 space-y-3">
	<div class="flex items-center justify-between gap-4">
		<div class="min-w-0">
			<label for="agent-commands-enabled" class="text-sm font-medium text-foreground">
				{m.settings_enable_agent_commands()}
			</label>
			<div class="mt-0.5 text-xs text-muted-foreground">
				{m.settings_agent_commands_description()} <a
					href={GARCON_SKILLS_URL}
					target="_blank"
					rel="noreferrer noopener"
					class="underline hover:text-foreground"
				>
					{m.settings_agent_commands_docs_link()}
				</a>
			</div>
		</div>
		<Switch
			id="agent-commands-enabled"
			checked={commands?.enabled ?? true}
			disabled={switchesDisabled}
			onCheckedChange={(checked) => void setCommandSetting('enabled', checked)}
		/>
	</div>

	{#if commands?.enabled && !commands.scriptPolicyConfigured && !applied && !defaultsOpen}
		<div class="flex items-center justify-between gap-4 border-t border-border pt-3">
			<label for="chat-id-discovery-enabled" class="text-sm text-foreground">
				{m.settings_enable_chat_id_discovery()}
			</label>
			<Switch
				id="chat-id-discovery-enabled"
				checked={commands.chatIdDiscovery}
				disabled={switchesDisabled}
				onCheckedChange={(checked) => void setCommandSetting('chatIdDiscovery', checked)}
			/>
		</div>
	{/if}

	{#if commands?.enabled || defaultsOpen}
		<div class="flex items-center justify-between gap-4 border-t border-border pt-3">
			<div>
				<label for="tickets-enabled" class="text-sm text-foreground">{m.settings_enable_tickets()}</label>
				<p class="text-xs text-muted-foreground">{m.settings_tickets_description()}</p>
			</div>
			<Switch
				id="tickets-enabled"
				checked={commands?.tickets ?? false}
				disabled={switchesDisabled}
				onCheckedChange={(checked) => void setCommandSetting('tickets', checked)}
			/>
		</div>

		<details bind:open={defaultsOpen}>
			<summary class="cursor-pointer text-sm font-medium">{m.script_permissions_global_defaults()}</summary>
			{#if defaultsOpen && !pendingSetting}
				<WorkspaceScriptPermissionSettings kind="scripts" onConfigured={() => { applied = true; }} />
			{/if}
		</details>
	{/if}

	{#if saveError}
		<div class="text-xs text-destructive" role="alert">{saveError}</div>
	{/if}
</div>
