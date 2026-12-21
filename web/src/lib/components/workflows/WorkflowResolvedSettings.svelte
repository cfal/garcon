<script lang="ts">
	import type { WorkflowSettings } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import { permissionLabel } from './workflow-permission-label.js';

	let { settings }: { settings: WorkflowSettings } = $props();
</script>

<div class="grid gap-1 rounded bg-muted p-2 [overflow-wrap:anywhere]">
	{#if settings.permissionMode}<strong>{permissionLabel(settings.permissionMode)}</strong>{/if}
	{#if settings.executorId}<span>{m.workflow_launch_executor()} · {settings.executorId}</span>{/if}
	{#if settings.projectPath}<span class="whitespace-pre-wrap font-mono">{settings.projectPath}</span>{/if}
	{#if settings.agentId}<span>{m.workflow_launch_agent()} · {settings.agentId}</span>{/if}
	{#if settings.model}<span>{m.workflow_preview_model({ model: settings.model })}</span>{/if}
	{#if settings.apiProviderId}<span>{m.workflow_preview_provider({ provider: settings.apiProviderId })}</span>{/if}
	{#if settings.modelEndpointId}<span>{m.workflow_preview_endpoint({ endpoint: settings.modelEndpointId })}</span>{/if}
	{#if settings.providerRevision !== undefined}<span>{m.workflow_provider_revision({ revision: settings.providerRevision })}</span>{/if}
	{#if settings.thinkingMode}<span>{m.workflow_preview_thinking({ mode: settings.thinkingMode })}</span>{/if}
	{#if settings.scriptPermissions}
		<span>{m.workflow_preview_script_permissions({ mode: settings.scriptPermissions.mode })}</span>
		{#if settings.scriptPermissions.mode === 'custom'}
			{#each Object.entries(settings.scriptPermissions.rules ?? {}) as [rule, value] (rule)}
				<span>{rule} · {value}</span>
			{/each}
		{/if}
	{/if}
</div>
