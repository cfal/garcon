<script lang="ts">
	import {
		adjacentNodeId,
		type WorkflowTraceModel,
	} from '$lib/workflows/trace/workflow-trace-model.js';
	import type { WorkflowTraceViewState } from '$lib/workflows/trace/workflow-trace-view-state.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import {
		operationBranchLabel,
		operationKindLabel,
		operationLabel,
		operationStatusLabel,
		statusTone,
	} from './workflow-labels.js';

	let {
		model,
		viewState,
		listId,
	}: {
		model: WorkflowTraceModel;
		viewState: WorkflowTraceViewState;
		listId: string;
	} = $props();
	let listElement = $state<HTMLElement | null>(null);
	const activeId = $derived(
		viewState.selectedId && model.byId.has(viewState.selectedId) ? viewState.selectedId : null,
	);

	function nodeName(id: string): string {
		const node = model.byId.get(id);
		return node ? operationLabel(node) : id;
	}

	function optionId(id: string): string {
		return `${listId}-option-${id}`;
	}

	function move(target: string | null): void {
		if (!target) return;
		viewState.select(target);
		listElement?.querySelector(`#${CSS.escape(optionId(target))}`)?.scrollIntoView({ block: 'nearest' });
	}

	function handleClick(event: MouseEvent): void {
		const option =
			event.target instanceof Element
				? event.target.closest<HTMLElement>('[data-workflow-list-item]')
				: null;
		const id = option?.dataset.workflowListItem;
		if (id && model.byId.has(id)) viewState.select(id);
	}

	function handleKeydown(event: KeyboardEvent): void {
		if (event.isComposing) return;
		if (event.key === 'ArrowDown') {
			event.preventDefault();
			move(adjacentNodeId(model, activeId, 1));
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			move(adjacentNodeId(model, activeId, -1));
		} else if (event.key === 'Home') {
			event.preventDefault();
			move(model.nodes[0]?.id ?? null);
		} else if (event.key === 'End') {
			event.preventDefault();
			move(model.nodes.at(-1)?.id ?? null);
		}
	}
</script>

{#if model.nodes.length === 0}
	<p class="p-3 text-xs text-muted-foreground">{m.workflow_trace_empty()}</p>
{:else}
	<ol
		bind:this={listElement}
		class="h-full min-h-0 overflow-auto p-1 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
		role="listbox"
		tabindex="0"
		aria-label={m.workflow_trace_list_label()}
		aria-activedescendant={activeId ? optionId(activeId) : undefined}
		onkeydown={handleKeydown}
		onclick={handleClick}
		data-workflow-trace-list={listId}
	>
		{#each model.nodes as node, index (node.id)}
			<li
				id={optionId(node.id)}
				role="option"
				aria-selected={node.id === activeId}
				class="flex cursor-pointer items-start gap-2 rounded px-2 py-1.5 text-xs hover:bg-accent"
				class:bg-accent={node.id === activeId}
				data-workflow-list-item={node.id}
			>
				<span class="w-6 shrink-0 text-right tabular-nums text-muted-foreground">{index + 1}</span>
				<span
					class="workflow-status-shape mt-1"
					data-tone={statusTone(node.status, node.awaiting)}
					aria-hidden="true"
				></span>
				<span class="min-w-0 flex-1">
					<span class="font-medium">{operationLabel(node)}</span>
					<span class="text-muted-foreground">
						· {operationKindLabel(node.kind)} · {operationStatusLabel(node.status, node.awaiting)}
					</span>
					<span class="block truncate text-[11px] text-muted-foreground">
						{operationBranchLabel(node.branchPath)}{#if node.forkFrom}
							· {m.workflow_trace_forked_from({ source: nodeName(node.forkFrom) })}{/if}
					</span>
				</span>
			</li>
		{/each}
	</ol>
{/if}
