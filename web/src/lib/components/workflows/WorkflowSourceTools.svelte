<script lang="ts">
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuLabel,
		DropdownMenuSeparator,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import EditorSettingsMenu from '$lib/components/files/EditorSettingsMenu.svelte';
	import Braces from '@lucide/svelte/icons/braces';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import Download from '@lucide/svelte/icons/download';
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import {
		WORKFLOW_SNIPPET_SIGNATURES,
		workflowSnippet,
		type WorkflowSnippet,
	} from '$lib/workflows/source/workflow-source-snippets.js';
	import { downloadWorkflowSourceFile } from '$lib/workflows/source/workflow-source-file.js';
	import * as m from '$lib/paraglide/messages.js';
	import { operationKindLabel } from './workflow-labels.js';

	let {
		session,
		onShowSource,
	}: {
		session: WorkflowDraftSession;
		onShowSource: (ref: WorkflowSourceRef) => void;
	} = $props();
	const outlineId = $props.id();
	const bundle = $derived(session.bundle);
	const files = $derived(Object.keys(bundle.files).sort());
	const current = $derived(session.validation.isCurrent(bundle));
	const actions = $derived(
		current ? (session.validation.result?.response.program?.actions ?? []) : [],
	);
	const inputFields = $derived(
		current ? Object.entries(session.validation.result?.response.program?.inputs ?? {}) : [],
	);
	const snippetLabels = {
		agent: m.workflow_kind_agent,
		decision: m.workflow_kind_decision,
		timer: m.workflow_kind_timer,
		parallel: m.workflow_insert_parallel,
	} satisfies Readonly<Record<WorkflowSnippet, () => string>>;
	const snippets = $derived(
		(Object.keys(snippetLabels) as WorkflowSnippet[]).map((kind) => ({
			kind,
			label: snippetLabels[kind](),
			signature: WORKFLOW_SNIPPET_SIGNATURES[kind],
			text: workflowSnippet(kind),
		})),
	);
	const iconButton =
		'flex h-7 w-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50';
	let outlineOpen = $state(false);
	let inserted = false;
</script>

<div class="flex shrink-0 flex-col border-b border-border bg-card" data-workflow-source-tools>
	<div class="flex min-h-9 items-center gap-1 px-2">
		<button
			type="button"
			class="flex min-w-0 items-center gap-1.5 rounded px-1.5 py-1 text-xs font-semibold hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			aria-expanded={outlineOpen}
			aria-controls={outlineId}
			title={m.workflow_outline()}
			onclick={() => (outlineOpen = !outlineOpen)}
			data-workflow-outline-toggle
		>
			<ChevronDown
				class="size-3.5 shrink-0 transition-transform {outlineOpen ? 'rotate-180' : ''}"
				aria-hidden="true"
			/>
			<span class="truncate font-mono">{session.entry}</span>
		</button>
		<div class="ms-auto flex items-center gap-1">
			<button
				type="button"
				class={iconButton}
				disabled={!session.canCheck}
				title={session.canCheck ? m.workflow_export() : m.workflow_export_recapture()}
				aria-label={m.workflow_export()}
				onclick={() => downloadWorkflowSourceFile(session.bundle, session.displayName)}
				data-workflow-export
			>
				<Download class="size-3.5" aria-hidden="true" />
			</button>
			{#if !session.manifest}
				<DropdownMenu>
					<DropdownMenuTrigger
						class={iconButton}
						aria-label={m.workflow_insert()}
						title={m.workflow_insert()}
					>
						<Braces class="size-3.5" aria-hidden="true" />
					</DropdownMenuTrigger>
					<DropdownMenuContent
						align="end"
						onCloseAutoFocus={(event) => {
							if (!inserted) return;
							inserted = false;
							event.preventDefault();
							session.editor?.focus();
						}}
					>
						<DropdownMenuLabel>{m.workflow_insert()}</DropdownMenuLabel>
						<DropdownMenuSeparator />
						{#each snippets as snippet (snippet.kind)}
							{#if snippet.text}
								{@const text = snippet.text}
								<DropdownMenuItem
									disabled={!session.editor}
									onSelect={() => {
										inserted = session.editor?.insertAtSelection(text) ?? false;
									}}
								>
									<span>{snippet.label}</span>
									<code class="ms-auto text-xs text-muted-foreground">{snippet.signature}</code>
								</DropdownMenuItem>
							{/if}
						{/each}
						{#if inputFields.length > 0}
							<DropdownMenuSeparator />
							<DropdownMenuLabel>{m.workflow_insert_input()}</DropdownMenuLabel>
							{#each inputFields as [field, kind] (field)}
								<DropdownMenuItem
									disabled={!session.editor}
									onSelect={() => {
										inserted =
											session.editor?.insertAtSelection(`inputs[${JSON.stringify(field)}]`) ??
											false;
									}}
								>
									<code>{field}</code>
									<span class="ms-auto text-xs text-muted-foreground">{kind}</span>
								</DropdownMenuItem>
							{/each}
						{/if}
					</DropdownMenuContent>
				</DropdownMenu>
				<EditorSettingsMenu />
			{/if}
		</div>
	</div>
	{#if outlineOpen}
		<ul
			id={outlineId}
			class="max-h-[40%] shrink-0 overflow-auto border-t border-border px-2 py-1 text-xs"
			aria-label={m.workflow_outline()}
			data-workflow-outline
		>
			{#each files as path (path)}
				<li class="break-all px-1 py-0.5 font-mono">{path}</li>
			{/each}
			{#each actions as action (action.id)}
				<li class="break-words">
					{#if action.source && (session.manifest || action.source.relativeFile === session.entry)}
						{@const ref = action.source}
						<button
							type="button"
							class="rounded px-2 py-0.5 text-start hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
							data-workflow-declaration={action.id}
							onclick={() => onShowSource(ref)}
						>
							{action.id} · {operationKindLabel(action.kind)}
						</button>
					{:else}
						<span class="px-2 text-muted-foreground"
							>{action.id} · {operationKindLabel(action.kind)}</span
						>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</div>
