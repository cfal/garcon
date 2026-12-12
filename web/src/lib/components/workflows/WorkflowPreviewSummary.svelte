<script lang="ts">
	import type { PermissionMode } from '$shared/chat-modes';
	import type { WorkflowPreviewResponse } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';
	import { operationKindLabel } from './workflow-labels.js';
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

	function permissionLabel(mode: PermissionMode): string {
		switch (mode) {
			case 'bypassPermissions':
				return m.workflow_permission_full_bypass();
			case 'manualBypass':
				return m.workflow_permission_manual_bypass();
			case 'acceptEdits':
				return m.workflow_permission_accept_edits();
			case 'plan':
				return m.workflow_permission_plan();
			case 'default':
				return m.workflow_permission_default();
		}
	}

	function isBypass(mode: PermissionMode | undefined): boolean {
		return mode === 'bypassPermissions' || mode === 'manualBypass';
	}
</script>

<div class="space-y-2" data-workflow-preview-summary>
	<p class="text-muted-foreground">
		{m.workflow_preview_budget({ count: preview.budget.maxLaunches })}
		· <span data-workflow-preview-digest>{m.workflow_preview_digest({ digest: preview.bundleDigest })}</span>
		· <span>{preview.semanticsVersion}</span>
		{#if lastSimulationDigest}
			·
			<span data-workflow-preview-simulation-match={preview.bundleDigest === lastSimulationDigest}
			>{preview.bundleDigest === lastSimulationDigest
				? m.workflow_preview_matches_simulation()
				: m.workflow_preview_differs_simulation()}</span
			>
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
							<span class="block text-muted-foreground">{operationKindLabel(action.kind)}</span>
							{#if action.nativePointFork !== undefined}
								<span class="block text-muted-foreground" data-workflow-preview-native-point>
									{action.nativePointFork ? m.workflow_preview_point_available() : m.workflow_preview_point_unavailable()}
								</span>
							{/if}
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
									>{m.workflow_preview_model({ model: action.model })}{inherited(
										'model',
										action.inherited,
									)}</span
								>{/if}
							{#if action.apiProviderId}<span class="block text-muted-foreground"
									>{m.workflow_preview_provider({ provider: action.apiProviderId })}{inherited(
										'apiProviderId',
										action.inherited,
									)}</span
								>{/if}
							{#if action.modelEndpointId}<span class="block text-muted-foreground"
									>{m.workflow_preview_endpoint({ endpoint: action.modelEndpointId })}{inherited(
										'modelEndpointId',
										action.inherited,
									)}</span
								>{/if}
							{#if action.thinkingMode}<span class="block text-muted-foreground"
									>{m.workflow_preview_thinking({ mode: action.thinkingMode })}{inherited(
										'thinkingMode',
										action.inherited,
									)}</span
								>{/if}
						</td>
						<td class="py-1 pr-2" data-workflow-preview-permission={action.permissionMode ?? ''}>
							{#if action.permissionMode}
								{#if isBypass(action.permissionMode)}
									<span class="workflow-badge border-status-warning-border bg-status-warning text-status-warning-foreground"
										>{permissionLabel(action.permissionMode)}</span
									>
								{:else}
									{permissionLabel(action.permissionMode)}
								{/if}
								{inherited('permissionMode', action.inherited)}
							{/if}
							{#if action.scriptPermissions}
								<span class="block" data-workflow-preview-script-permissions>{m.workflow_preview_script_permissions({ mode: action.scriptPermissions.mode })}</span>
								{#if action.scriptPermissions.mode === 'custom'}
									{@const rules = Object.entries(action.scriptPermissions.rules ?? {})}
									{@const denied = rules.filter(([, value]) => value === 'deny')}
									{#each rules.filter(([, value]) => value !== 'deny') as [rule, value] (rule)}
										<span class="block text-muted-foreground">{rule}: {value}</span>
									{/each}
									{#if denied.length}
										<details class="text-muted-foreground">
											<summary class="cursor-pointer">{m.workflow_preview_script_denied({ count: denied.length })}</summary>
											<ul>{#each denied as [rule] (rule)}<li>{m.workflow_preview_script_rule_denied({ rule })}</li>{/each}</ul>
										</details>
									{/if}
								{/if}
							{/if}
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
