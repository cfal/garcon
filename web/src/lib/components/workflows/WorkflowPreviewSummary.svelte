<script lang="ts">
	import type { WorkflowActionKind, WorkflowPreviewResponse } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowProblems from './WorkflowProblems.svelte';

	let {
		preview,
		lastSimulationDigest = null,
		kindLabel,
	}: {
		preview: WorkflowPreviewResponse;
		lastSimulationDigest?: string | null;
		kindLabel: (kind: WorkflowActionKind) => string;
	} = $props();

	function inherited(field: string, inheritedFields: readonly string[]): string {
		return inheritedFields.includes(field) ? ` ${m.workflow_preview_inherited()}` : '';
	}
</script>

<div class="space-y-2" data-workflow-preview-summary>
	<p class="text-muted-foreground">
		{m.workflow_preview_budget({ count: preview.budget.maxLaunches })}
		{#if lastSimulationDigest}
			·
			{preview.bundleDigest === lastSimulationDigest
				? m.workflow_preview_matches_simulation()
				: m.workflow_preview_differs_simulation()}
		{/if}
	</p>
	<div class="overflow-auto">
		<table class="w-full border-collapse text-left">
			<caption class="sr-only">{m.workflow_preview_actions()}</caption>
			<thead>
				<tr class="border-b border-border text-muted-foreground">
					<th class="py-1 pr-2 font-medium">{m.workflow_preview_action()}</th>
					<th class="py-1 pr-2 font-medium">{m.workflow_preview_target()}</th>
					<th class="py-1 pr-2 font-medium">{m.workflow_preview_agent()}</th>
					<th class="py-1 pr-2 font-medium">{m.workflow_preview_permission()}</th>
					<th class="py-1 font-medium">{m.workflow_preview_max()}</th>
				</tr>
			</thead>
			<tbody>
				{#each preview.actions as action (action.actionId)}
					<tr class="border-b border-border align-top">
						<td class="py-1 pr-2">
							<span class="font-medium">{action.actionId}</span>
							<span class="block text-muted-foreground">{kindLabel(action.kind)}</span>
							{#if action.script !== undefined}
								<pre class="mt-1 max-h-24 overflow-auto whitespace-pre-wrap rounded bg-muted p-1 font-mono">{action.script}</pre>
							{/if}
						</td>
						<td class="py-1 pr-2 break-all">
							{action.executorId ?? ''}{inherited('executorId', action.inherited)}
							<span class="block text-muted-foreground"
								>{action.projectPath ?? ''}{inherited('projectPath', action.inherited)}</span
							>
						</td>
						<td class="py-1 pr-2">
							{action.agentId ?? ''}{inherited('agentId', action.inherited)}
							{#if action.model}<span class="block text-muted-foreground"
									>{action.model}{inherited('model', action.inherited)}</span
								>{/if}
						</td>
						<td class="py-1 pr-2" class:font-semibold={action.permissionMode === 'bypassPermissions'}>
							{action.permissionMode ?? ''}{inherited('permissionMode', action.inherited)}
						</td>
						<td class="py-1 tabular-nums">{action.maxActivations}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
	{#if preview.forkPairs.length > 0}
		<div>
			<h4 class="font-medium">{m.workflow_preview_forks()}</h4>
			<ul>
				{#each preview.forkPairs as pair (`${pair.sourceActionId}:${pair.targetActionId}`)}
					<li>
						{m.workflow_preview_fork_pair({ source: pair.sourceActionId, target: pair.targetActionId })}
						·
						{pair.status === 'supported'
							? m.workflow_preview_fork_supported()
							: pair.status === 'unverified'
								? m.workflow_preview_fork_unverified()
								: m.workflow_preview_fork_refused()}
						{#if pair.reason}<span class="text-muted-foreground"> ({pair.reason})</span>{/if}
					</li>
				{/each}
			</ul>
		</div>
	{/if}
	{#if preview.diagnostics.length > 0}
		<WorkflowProblems diagnostics={preview.diagnostics} stale={false} onNavigate={() => undefined} />
	{/if}
</div>
