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
	let isSaving = $derived(pendingSetting !== null);

	async function setCommandSetting(
		key: AgentCommandSettingKey,
		enabled: boolean,
	): Promise<void> {
		if (isSaving || commands?.[key] === enabled) return;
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
			disabled={isSaving}
			onCheckedChange={(checked) => void setCommandSetting('enabled', checked)}
		/>
	</div>

	{#if commands?.enabled && !commands.scriptPolicyConfigured && !applied && !defaultsOpen}
		<div class="space-y-2 border-t border-border pt-3">
			<div class="flex items-center justify-between gap-4">
				<label for="chat-id-discovery-enabled" class="text-sm text-foreground">
					{m.settings_enable_chat_id_discovery()}
				</label>
				<Switch
					id="chat-id-discovery-enabled"
					checked={commands?.chatIdDiscovery ?? true}
					disabled={isSaving}
					onCheckedChange={(checked) => void setCommandSetting('chatIdDiscovery', checked)}
				/>
			</div>
			<div class="flex items-center justify-between gap-4">
				<label for="send-message-enabled" class="text-sm text-foreground">
					{m.settings_enable_send_message()}
				</label>
				<Switch
					id="send-message-enabled"
					checked={commands?.sendMessage ?? true}
					disabled={isSaving}
					onCheckedChange={(checked) => void setCommandSetting('sendMessage', checked)}
				/>
			</div>
			<div class="flex items-center justify-between gap-4">
				<div>
					<label for="start-agent-enabled" class="text-sm text-foreground">{m.settings_enable_start_agent()}</label>
					<p class="text-xs text-muted-foreground">{m.settings_start_agent_description()}</p>
				</div>
				<Switch
					id="start-agent-enabled"
					checked={commands?.startAgent ?? true}
					disabled={isSaving}
					onCheckedChange={(checked) => void setCommandSetting('startAgent', checked)}
				/>
			</div>
			<div class="flex items-center justify-between gap-4">
				<div>
					<label for="resume-agent-enabled" class="text-sm text-foreground">{m.settings_enable_resume_agent()}</label>
					<p class="text-xs text-muted-foreground">{m.settings_resume_agent_description()}</p>
				</div>
				<Switch
					id="resume-agent-enabled"
					checked={commands?.resumeAgent ?? true}
					disabled={isSaving}
					onCheckedChange={(checked) => void setCommandSetting('resumeAgent', checked)}
				/>
			</div>
			<div class="flex items-center justify-between gap-4">
				<div>
					<label for="schedule-enabled" class="text-sm text-foreground">{m.settings_enable_schedule()}</label>
					<p class="text-xs text-muted-foreground">{m.settings_schedule_description()}</p>
				</div>
				<Switch
					id="schedule-enabled"
					checked={commands?.schedule ?? true}
					disabled={isSaving}
					onCheckedChange={(checked) => void setCommandSetting('schedule', checked)}
				/>
			</div>
			<div class="flex items-center justify-between gap-4">
				<div>
					<label for="tickets-enabled" class="text-sm text-foreground">{m.settings_enable_tickets()}</label>
					<p class="text-xs text-muted-foreground">{m.settings_tickets_description()}</p>
				</div>
				<Switch
					id="tickets-enabled"
					checked={commands?.tickets ?? true}
					disabled={isSaving}
					onCheckedChange={(checked) => void setCommandSetting('tickets', checked)}
				/>
			</div>
		</div>
	{/if}

	{#if commands?.enabled}
		<details bind:open={defaultsOpen}>
			<summary class="cursor-pointer text-sm font-medium">{m.script_permissions_global_defaults()}</summary>
			{#if defaultsOpen}
				<WorkspaceScriptPermissionSettings kind="scripts" onConfigured={() => { applied = true; }} />
			{/if}
		</details>
	{/if}

	{#if saveError}
		<div class="text-xs text-destructive" role="alert">{saveError}</div>
	{/if}
</div>
