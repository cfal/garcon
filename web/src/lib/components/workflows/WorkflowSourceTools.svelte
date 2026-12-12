<script lang="ts">
	import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger } from '$lib/components/ui/dropdown-menu';
	import Braces from '@lucide/svelte/icons/braces';
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import { workflowSnippet, type WorkflowSnippet } from '$lib/workflows/source/workflow-source-snippets.js';
	import * as m from '$lib/paraglide/messages.js';
	import { operationKindLabel } from './workflow-labels.js';

	let { session, onShowSource }: {
		session: WorkflowDraftSession;
		onShowSource: (ref: WorkflowSourceRef) => void;
	} = $props();
	const bundle = $derived(session.bundle);
	const files = $derived(Object.keys(bundle.files).sort());
	const current = $derived(session.validation.isCurrent(bundle));
	const actions = $derived(current ? session.validation.result?.response.program?.actions ?? [] : []);
	const version = $derived(bundle.semanticsVersion);
	const snippets = $derived([
		{ kind: 'agent', label: m.workflow_kind_agent(), signature: 'agent { ... }' },
		{ kind: 'decision', label: m.workflow_kind_decision(), signature: 'user_decision { ... }' },
		{ kind: 'timer', label: m.workflow_kind_timer(), signature: 'wf:sleep_until(instant)' },
		{ kind: 'parallel', label: m.workflow_insert_parallel(), signature: 'wf:parallel { ... }' },
	].map(({ kind, label, signature }) => ({ kind, label, signature, text: workflowSnippet(kind as WorkflowSnippet, version) })));
	let inserted = false;
</script>

<div class="max-h-[28%] shrink-0 overflow-auto border-b border-border px-2 py-1 text-xs" data-workflow-source-tools>
	<div class="flex flex-wrap items-start justify-between gap-2">
		<details class="min-w-0 flex-1">
			<summary class="cursor-pointer rounded px-1 py-1 font-semibold focus-visible:ring-2 focus-visible:ring-ring">{m.workflow_outline()}</summary>
			<ul class="space-y-0.5 px-1 pb-1">
				{#each files as path (path)}
					<li class="break-all font-mono">{path}</li>
				{/each}
				{#each actions as action (action.id)}
					<li class="break-words">
						{#if action.source && (session.manifest || action.source.relativeFile === session.entry)}
							{@const ref = action.source}
							<button type="button" class="rounded px-2 py-0.5 text-start hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
								data-workflow-declaration={action.id} onclick={() => onShowSource(ref)}>{action.id} · {operationKindLabel(action.kind)}</button>
						{:else}
							<span class="px-2 text-muted-foreground">{action.id} · {operationKindLabel(action.kind)}</span>
						{/if}
					</li>
				{/each}
			</ul>
		</details>
		{#if !session.manifest}
			<DropdownMenu>
				<DropdownMenuTrigger class="workflow-button" aria-label={m.workflow_insert()} title={m.workflow_insert()}>
					<Braces class="size-3.5" aria-hidden="true" />
				</DropdownMenuTrigger>
				<DropdownMenuContent align="end" onCloseAutoFocus={(event) => {
					if (!inserted) return;
					inserted = false;
					event.preventDefault();
					session.editor?.focus();
				}}>
					<DropdownMenuLabel>{m.workflow_insert()}</DropdownMenuLabel>
					<DropdownMenuSeparator />
					{#each snippets as snippet (snippet.kind)}
						{#if snippet.text}
							{@const text = snippet.text}
							<DropdownMenuItem disabled={!session.editor} onSelect={() => {
								inserted = session.editor?.insertAtSelection(text) ?? false;
							}}>
								<span>{snippet.label}</span><code class="ms-auto text-xs text-muted-foreground">{snippet.signature}</code>
							</DropdownMenuItem>
						{/if}
					{/each}
				</DropdownMenuContent>
			</DropdownMenu>
		{/if}
	</div>
</div>
