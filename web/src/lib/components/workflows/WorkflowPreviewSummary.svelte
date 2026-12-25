<script lang="ts">
	import { agentLabelFor } from '$lib/agents/agent-labels.js';
	import { UNLIMITED_LAUNCHES } from '$lib/workflows/launch/workflow-launch-limit.js';
	import { permissionLabel } from './workflow-permission-label.js';
	import type { WorkflowControllerCapability, WorkflowPreviewResponse } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import { operationKindLabel } from './workflow-labels.js';
	import { customScriptRuleEntries, workflowScriptLimitLabel } from './workflow-script-limit-summary.js';
	import WorkflowProblems from './WorkflowProblems.svelte';

	let {
		preview,
		lastSimulationDigest = null,
	}: {
		preview: WorkflowPreviewResponse;
		lastSimulationDigest?: string | null;
	} = $props();

	function inherited(field: string, inheritedFields: readonly string[]): string {
		return inheritedFields.includes(field) ? ` ${m.workflow_preview_inherited()}` : '';
	}

	const capabilityLabels = {
		listChats: m.workflow_workspace_list_chats,
		captureCheckpoint: m.workflow_workspace_capture_checkpoint,
		searchTranscripts: m.workflow_workspace_search_transcripts,
		readChat: m.workflow_workspace_read_chat,
		resumeAgent: m.workflow_workspace_resume_agent,
		stopAgent: m.workflow_workspace_stop_agent,
		ticketRead: m.workflow_controller_ticket_read,
		ticketWrite: m.workflow_workspace_ticket_write,
		schedulePrompt: m.workflow_workspace_schedule_prompt,
	} satisfies Record<WorkflowControllerCapability, () => string>;
	const capabilities = $derived([...new Set(preview.controllerActions.capabilities)]);
	const diagnostics = $derived(preview.diagnostics.filter((item) => item.severity === 'error'));
	const notes = $derived([...new Set(preview.diagnostics.filter((item) => item.severity !== 'error').map((item) => item.message))]);
</script>

<section class="min-w-0 space-y-2 text-xs [overflow-wrap:anywhere]" data-workflow-preview-summary>
	{#if preview.controllerActions.used?.length}
		<p data-workflow-operations>
			<strong>{m.workflow_operations_used()}</strong>
			{preview.controllerActions.used.map((key) => capabilityLabels[key]()).join(' · ')}
		</p>
	{/if}
	{#if capabilities.length}
		<details data-workflow-controller-actions>
			<summary class="cursor-pointer font-medium">
				{capabilities.length === Object.keys(capabilityLabels).length
					? m.workflow_controller_access()
					: capabilities.map((key) => capabilityLabels[key]()).join(' · ')}
			</summary>
			<p class="mt-1 text-muted-foreground">{m.workflow_controller_targets()}</p>
			<ul class="mt-1 grid gap-1 text-muted-foreground sm:grid-cols-2">
				{#each capabilities as key (key)}<li>{capabilityLabels[key]()}</li>{/each}
			</ul>
		</details>
	{/if}
	{#if preview.actions.length}<h3 class="font-semibold">{m.workflow_preview_actions()}</h3>{/if}
	<ul class="@container/steps divide-y divide-border">
		{#each preview.actions as action (action.actionId)}
			<li>
				<details>
					<summary class="cursor-pointer list-none rounded-sm py-2 focus-visible:ring-2 focus-visible:ring-ring">
						<span class="grid grid-cols-[minmax(0,1fr)_fit-content(65%)] items-center gap-x-3 gap-y-1 @lg/steps:grid-cols-[minmax(0,1fr)_minmax(0,2fr)_fit-content(35%)]">
							<span class="font-medium">› {action.actionId}</span>
							<span class="col-span-full min-w-0 @lg/steps:col-span-1">
								{action.kind === 'user_decision' ? m.workflow_preview_you() : action.agentId ? agentLabelFor(action.agentId) : operationKindLabel(action.kind)}
								{#if action.dynamicModel}<span class="block">{m.workflow_preview_model({ model: m.workflow_chosen_later() })}</span>{/if}
								{#if action.dynamicProject}<span class="block">{m.workflow_project_later()}</span>{/if}
								{#if action.kind === 'agent' && action.model && !action.dynamicModel}
									<span class="block text-muted-foreground">{action.model}</span>
								{/if}
							</span>
							<span class="col-start-2 row-start-1 min-w-0 justify-self-end @lg/steps:col-start-3" data-workflow-preview-permission={action.permissionMode ?? ''}>
								{#if action.permissionMode}
									<span class="block rounded bg-muted px-1.5 py-0.5 text-center font-medium text-foreground">{permissionLabel(action.permissionMode)}</span>
									{#if action.inherited.includes('permissionMode')}<span class="sr-only"> {m.workflow_preview_inherited()}</span>{/if}
								{/if}
							</span>
						</span>
					</summary>
					<div class="grid gap-1 pb-3 pl-3 text-muted-foreground">
						<span data-workflow-step-kind>{operationKindLabel(action.kind)}</span>
						{#if action.executorId}<span>{action.executorId}{inherited('executorId', action.inherited)}</span>{/if}
						{#if action.projectPath}<span>{action.projectPath}{inherited('projectPath', action.inherited)}</span>{/if}
						{#if action.agentId}<span>{action.agentId}{inherited('agentId', action.inherited)}</span>{/if}
						{#if action.model}<span>{m.workflow_preview_model({ model: action.model })}{inherited('model', action.inherited)}</span>{/if}
						{#if action.apiProviderId}<span>{m.workflow_preview_provider({ provider: action.apiProviderId })}{inherited('apiProviderId', action.inherited)}</span>{/if}
						{#if action.modelEndpointId}<span>{m.workflow_preview_endpoint({ endpoint: action.modelEndpointId })}{inherited('modelEndpointId', action.inherited)}</span>{/if}
						{#if action.thinkingMode}<span>{m.workflow_preview_thinking({ mode: action.thinkingMode })}{inherited('thinkingMode', action.inherited)}</span>{/if}
						{#if action.script !== undefined}
							<pre class="max-h-24 overflow-auto whitespace-pre-wrap rounded bg-muted p-2 font-mono">{action.script}</pre>
						{/if}
						{#if action.nativePointFork !== undefined}
							<span data-workflow-preview-native-point>{action.nativePointFork ? m.workflow_preview_point_available() : m.workflow_preview_point_unavailable()}</span>
						{/if}
						{#if action.kind === 'agent' && !action.scriptPermissions}
							<span class="block text-muted-foreground">{m.workflow_executor_rules()}</span>
						{:else if action.scriptPermissions}
							<span class="block" data-workflow-preview-script-permissions>{m.workflow_preview_script_permissions({ mode: workflowScriptLimitLabel(action.scriptPermissions) })}</span>
							{#if typeof action.scriptPermissions !== 'string'}
								{@const entries = customScriptRuleEntries(action.scriptPermissions)}
								{#each entries.selected as item (item.label)}
									<span class="block text-muted-foreground">{item.label}: {item.value}</span>
								{/each}
								{#if entries.deniedLabels.length}
									<details class="text-muted-foreground">
										<summary class="cursor-pointer">{m.workflow_preview_script_denied({ count: entries.deniedLabels.length })}</summary>
										<ul>{#each entries.deniedLabels as label (label)}<li>{m.workflow_preview_script_rule_denied({ rule: label })}</li>{/each}</ul>
									</details>
								{/if}
							{/if}
						{/if}
						{#if action.maxActivations && action.maxActivations !== UNLIMITED_LAUNCHES}
							<span>{m.workflow_preview_max()} {action.maxActivations}</span>
						{/if}
					</div>
				</details>
			</li>
		{/each}
	</ul>
	{#if lastSimulationDigest}
		<span data-workflow-preview-simulation-match={preview.bundleDigest === lastSimulationDigest}>
			{preview.bundleDigest === lastSimulationDigest ? m.workflow_preview_matches_simulation() : m.workflow_preview_differs_simulation()}
		</span>
	{/if}
	<details class="text-muted-foreground">
		<summary class="cursor-pointer">{m.workflow_preview_details()}</summary>
		<p>{preview.budget.maxLaunches === undefined ? m.workflow_unlimited() : m.workflow_preview_budget({ count: preview.budget.maxLaunches })}</p>
		<p data-workflow-preview-digest>{m.workflow_preview_digest({ digest: preview.bundleDigest })}</p>
		<p>{preview.semanticsVersion}</p>
		{#each notes as note (note)}<p>{note}</p>{/each}
	</details>
	{#if diagnostics.length > 0}
		<WorkflowProblems {diagnostics} stale={false} onNavigate={() => undefined} />
	{/if}
</section>
