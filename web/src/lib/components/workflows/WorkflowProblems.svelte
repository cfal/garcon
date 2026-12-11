<script lang="ts">
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import type { WorkflowDiagnostic, WorkflowSourceRef } from '$shared/workflow-types';
	import * as m from '$lib/paraglide/messages.js';

	let {
		diagnostics,
		stale,
		onNavigate,
	}: {
		diagnostics: readonly WorkflowDiagnostic[];
		stale: boolean;
		onNavigate: (ref: WorkflowSourceRef) => void;
	} = $props();
</script>

<div class="flex min-h-0 flex-col" data-workflow-problems>
	<h3 class="sr-only">{m.workflow_problems_title()}</h3>
	{#if stale}
		<p class="px-3 py-1 text-xs text-muted-foreground" role="status">
			{m.workflow_problems_stale()}
		</p>
	{/if}
	{#if diagnostics.length > 0}
		<ul class="min-h-0 overflow-auto" aria-label={m.workflow_problems_title()}>
			{#each diagnostics as diagnostic, index (index)}
				<li>
					{#if diagnostic.source}
						{@const source = diagnostic.source}
						<button
							type="button"
							class="flex w-full items-start gap-2 px-3 py-1.5 text-left text-xs hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
							onclick={() => onNavigate(source)}
						>
							{@render icon(diagnostic)}
							<span class="min-w-0 flex-1">
								<span class="font-medium">{diagnostic.message}</span>
								<span class="ml-1 text-muted-foreground">
									{m.workflow_problem_location({
										file: source.relativeFile,
										line: source.line,
									})}
								</span>
							</span>
						</button>
					{:else}
						<div class="flex items-start gap-2 px-3 py-1.5 text-xs">
							{@render icon(diagnostic)}
							<span class="min-w-0 flex-1 font-medium">{diagnostic.message}</span>
						</div>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</div>

{#snippet icon(diagnostic: WorkflowDiagnostic)}
	{#if diagnostic.severity === 'error'}
		<CircleAlert class="mt-0.5 h-3.5 w-3.5 shrink-0 text-destructive" aria-hidden="true" />
		<span class="sr-only">{m.workflow_problem_error()}</span>
	{:else}
		<TriangleAlert
			class="mt-0.5 h-3.5 w-3.5 shrink-0 text-status-warning-foreground"
			aria-hidden="true"
		/>
		<span class="sr-only">{m.workflow_problem_warning()}</span>
	{/if}
{/snippet}
