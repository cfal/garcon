<script lang="ts">
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import Circle from '@lucide/svelte/icons/circle';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import { workflowEditorStatus } from './workflow-editor-status.js';
	import WorkflowProblems from './WorkflowProblems.svelte';

	let {
		session,
		onNavigate,
	}: {
		session: WorkflowDraftSession;
		onNavigate: (ref: WorkflowSourceRef) => void;
	} = $props();
	const problemsId = $props.id();
	const status = $derived(workflowEditorStatus(session));
	const diagnostics = $derived(session.validation.diagnostics);
	const validationError = $derived(
		session.validation.status === 'failed' ? session.validation.error : null,
	);
	const problemsStale = $derived(
		!session.validation.isCurrent(session.bundle) && session.validation.result !== null,
	);
	const showProblems = $derived(diagnostics.length > 0 || problemsStale);
	const toneClass = $derived.by(() => {
		switch (status.tone) {
			case 'success':
				return 'text-status-success-foreground';
			case 'error':
				return 'text-destructive';
			case 'warning':
				return 'text-status-warning-foreground';
			default:
				return 'text-muted-foreground';
		}
	});
	let problemsOpen = $state(true);
</script>

<div class="flex shrink-0 flex-col border-t border-border bg-card" data-workflow-editor-status>
	{#if problemsOpen && showProblems}
		<div
			class="max-h-[40%] overflow-auto border-b border-border"
			id={problemsId}
			data-workflow-problems-panel
		>
			<WorkflowProblems {diagnostics} stale={problemsStale} {onNavigate} />
		</div>
	{/if}
	<div class="flex min-h-9 items-center gap-2 px-3 py-1.5 text-xs">
		<span class="shrink-0 {toneClass}" data-tone={status.tone}>
			{#if status.tone === 'success'}
				<CircleCheck class="size-4" aria-hidden="true" />
			{:else if status.tone === 'error'}
				<CircleAlert class="size-4" aria-hidden="true" />
			{:else if status.tone === 'warning'}
				<TriangleAlert class="size-4" aria-hidden="true" />
			{:else if status.tone === 'processing'}
				<LoaderCircle class="size-4 animate-spin" aria-hidden="true" />
			{:else}
				<Circle class="size-4" aria-hidden="true" />
			{/if}
		</span>
		<span role="status" data-workflow-validation-status data-status={status.kind}>
			{status.text}
			{#if validationError}<span class="sr-only">{validationError}</span>{/if}
		</span>
		{#if status.kind === 'failed'}
			<button
				type="button"
				class="workflow-button ml-auto"
				disabled={!session.canCheck}
				onclick={() => session.checkNow()}
				data-workflow-check
			>
				{m.workflow_validate()}
			</button>
		{:else if showProblems}
			<button
				type="button"
				class="ml-auto flex items-center gap-1 rounded px-1.5 py-0.5 font-medium hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				aria-expanded={problemsOpen}
				aria-controls={problemsId}
				onclick={() => (problemsOpen = !problemsOpen)}
				data-workflow-problems-toggle
			>
				{m.workflow_problems_title()}
				<ChevronDown
					class="size-3.5 transition-transform {problemsOpen ? '' : 'rotate-180'}"
					aria-hidden="true"
				/>
			</button>
		{/if}
	</div>
</div>
