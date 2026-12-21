<script lang="ts">
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { actionFor } from './workflow-simulation-labels.js';
	import { operationBranchLabel, operationLabel } from './workflow-labels.js';
	import WorkflowFixtureForm from './WorkflowFixtureForm.svelte';

	let {
		session,
		traceId,
	}: {
		session: WorkflowDraftSession;
		traceId: string;
	} = $props();
	const simulation = $derived(session.simulation);
	const program = $derived(session.validation.result?.response.program ?? null);
	const pending = $derived(simulation.result?.response.pending ?? []);
	const unavailable = $derived(simulation.activity === 'running' || simulation.scenarioStale);
</script>

{#if pending.length > 0}
	<section
		class="flex flex-col gap-2 border-t border-border pt-3 text-[13px]"
		aria-label={m.workflow_pending_title()}
		data-workflow-pending
	>
		<h3 class="text-[13px] font-semibold">{m.workflow_pending_title()}</h3>
		{#if simulation.scenarioStale}
			<p role="status" class="text-muted-foreground">{m.workflow_pending_scenario_changed()}</p>
		{/if}
		{#each pending as item (item.operationId)}
			{@const operation = simulation.model.byId.get(item.operationId)?.operation}
			{@const data = operation?.data}
			{@const deadline = data?.dueAtMs}
			<div class="rounded border border-border p-2">
				<p class="mb-1">
					{m.workflow_pending_needs({
						operation: operationLabel(item),
						branch: operationBranchLabel(item.branchPath),
					})}
				</p>
				{#if item.prompt}<p class="mb-2 whitespace-pre-wrap break-words">{item.prompt}</p>{/if}
				<WorkflowFixtureForm
					operationId={item.operationId}
					turnKind={actionFor(program, item.actionId)?.kind === 'shell' ? 'shell' : 'chat'}
					formId={`${traceId}-pending-${item.operationId}`}
					accepts={item.accepts}
					choices={item.choices}
					signals={actionFor(program, item.actionId)?.signals}
					timerDeadline={item.kind === 'timer' && typeof deadline === 'number'
						? deadline
						: undefined}
					workspaceIntent={data}
					submitLabel={m.workflow_pending_continue()}
					disabled={unavailable}
					onsubmit={(observation) => {
						if (unavailable) return;
						session.scenario.appendFixture({
							branchPath: item.branchPath,
							actionId: item.actionId,
							occurrence: item.occurrence,
							observation,
						});
						session.simulate({ pinned: true });
					}}
				/>
			</div>
		{/each}
	</section>
{/if}
