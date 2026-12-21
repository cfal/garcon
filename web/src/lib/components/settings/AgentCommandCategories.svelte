<script lang="ts">
	import { Switch } from '$lib/components/ui/switch';
	import type { AgentCommandSettingKey, AgentCommandsFeatureSettings } from '$shared/settings';
	import * as m from '$lib/paraglide/messages.js';

	let {
		commands,
		disabled = false,
		onToggle,
	}: {
		commands: AgentCommandsFeatureSettings;
		disabled?: boolean;
		onToggle: (key: AgentCommandSettingKey, enabled: boolean) => void;
	} = $props();

	const id = $props.id();
	const categories: readonly {
		key: AgentCommandSettingKey;
		label: () => string;
		description?: () => string;
	}[] = [
		{ key: 'chatIdDiscovery', label: m.settings_enable_chat_id_discovery },
		{ key: 'sendMessage', label: m.settings_enable_send_message },
		{
			key: 'startAgent',
			label: m.settings_enable_start_agent,
			description: m.settings_start_agent_description,
		},
		{
			key: 'resumeAgent',
			label: m.settings_enable_resume_agent,
			description: m.settings_resume_agent_description,
		},
		{
			key: 'schedule',
			label: m.settings_enable_schedule,
			description: m.settings_schedule_description,
		},
		{
			key: 'tickets',
			label: m.settings_enable_tickets,
			description: m.settings_tickets_description,
		},
	];
</script>

<fieldset class="min-w-0 space-y-2 border-t border-border pt-3">
	<legend class="text-sm font-medium text-foreground">
		{m.settings_permissions_master_categories()}
	</legend>
	<div class="grid min-w-0 gap-3 sm:grid-cols-2 sm:gap-x-6">
		{#each categories as category (category.key)}
			<div class="flex min-w-0 items-start justify-between gap-3">
				<div class="min-w-0">
					<label for={`${id}-${category.key}`} class="text-sm text-foreground">
						{category.label()}
					</label>
					{#if category.description}
						<p id={`${id}-${category.key}-description`} class="text-xs text-muted-foreground">
							{category.description()}
						</p>
					{/if}
				</div>
				<Switch
					id={`${id}-${category.key}`}
					bind:checked={() => commands[category.key], (checked) => onToggle(category.key, checked)}
					{disabled}
					aria-describedby={category.description ? `${id}-${category.key}-description` : undefined}
				/>
			</div>
		{/each}
	</div>
</fieldset>
