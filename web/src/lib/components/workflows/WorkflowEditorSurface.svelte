<script lang="ts">
	import { untrack } from 'svelte';
	import X from '@lucide/svelte/icons/x';
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import { getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import { CompositeRendererProvider } from '$lib/workspace/composite-renderer-provider.js';
	import { getSurfaceFrameBridge } from '$lib/workspace/surface-frame-context.js';
	import type { WorkflowEditorPane } from '$lib/workflows/drafts/workflow-draft-storage.js';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowEditorToolbar from './WorkflowEditorToolbar.svelte';
	import WorkflowManifestPanel from './WorkflowManifestPanel.svelte';
	import WorkflowPaneResizer from './WorkflowPaneResizer.svelte';
	import WorkflowProblems from './WorkflowProblems.svelte';
	import WorkflowSimulationPanel from './WorkflowSimulationPanel.svelte';
	import WorkflowSourceEditor from './WorkflowSourceEditor.svelte';
	import WorkflowSourceTools from './WorkflowSourceTools.svelte';
	import WorkflowPaneTabs from './WorkflowPaneTabs.svelte';
	import { retainedLayoutWidth } from './workflow-layout-width.js';
	import './workflows.css';

	const WIDE_EDITOR_PX = 900;

	let {
		surfaceId,
		draftId,
		presentation,
		visible,
	}: {
		surfaceId: string;
		draftId: string;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const frame = getSurfaceFrameBridge();
	const host = new CompositeRendererProvider();
	const session = $derived(workflows.draft(draftId));
	let width = $state(0);
	let body = $state<HTMLElement | null>(null);
	const wide = $derived(presentation !== 'mobile' && width >= WIDE_EDITOR_PX);
	const traceId = $derived(`workflow-${presentation}-${draftId}`);
	const problemsStale = $derived(
		session ? !session.validation.isCurrent(session.bundle) && session.validation.result !== null : false,
	);

	$effect(() => untrack(() => frame.provideRenderer(host)));
	$effect(() => {
		const shown = visible;
		untrack(() => {
			if (!shown) frame.deactivate();
			else if (!frame.active) void frame.activate(false).catch(() => undefined);
		});
	});

	function showSourceRef(ref: WorkflowSourceRef): void {
		session?.showSource(ref, presentation);
	}

</script>

{#snippet sourcePanel(draft: NonNullable<typeof session>)}
	{#if visible}<WorkflowSourceTools session={draft} onShowSource={showSourceRef} />{/if}
	<div class="min-h-0 flex-1">
		{#if draft.manifest}
			<WorkflowManifestPanel manifest={draft.manifest}
				onOpenFile={(path) => draft.showSource({ bundleDigest: '', relativeFile: path, line: 1 }, presentation)} />
		{:else}
			<WorkflowSourceEditor view={draft.view} {host} primary label={m.workflow_source_label()} />
		{/if}
	</div>
	<div class="max-h-[30%] shrink-0 overflow-auto border-t border-border">
		<WorkflowProblems diagnostics={draft.validation.diagnostics} stale={problemsStale} onNavigate={showSourceRef} />
	</div>
{/snippet}

{#snippet simulationPanel(draft: NonNullable<typeof session>)}
	<WorkflowSimulationPanel session={draft} {visible} {traceId} onShowSource={showSourceRef} />
{/snippet}

<div
	class="flex h-full min-h-0 flex-col bg-background"
	style:display={visible ? undefined : 'none'}
	{@attach retainedLayoutWidth((next) => (width = next))}
	data-workflow-editor-surface={surfaceId}
>
	{#if !workflows.ownerReady}
		<div class="grid h-full place-items-center text-sm text-muted-foreground" role="status">
			{m.workflow_loading()}
		</div>
	{:else if !session}
		<div class="grid h-full place-items-center text-sm text-muted-foreground">
			<div class="text-center">
				<p>{m.workflow_draft_unavailable()}</p>
				<button
					type="button"
					class="workflow-button mt-3"
					onclick={() => void workspace.closeSurface(surfaceId)}
				>
					<X class="h-3.5 w-3.5" aria-hidden="true" />{m.workspace_close_view()}
				</button>
			</div>
		</div>
	{:else}
		<WorkflowEditorToolbar {session} {presentation} {visible} />
		{#if wide}
			<div class="flex min-h-0 flex-1" bind:this={body}>
				<div class="flex min-h-0 min-w-0 flex-col" style:flex-basis={`${session.sourceRatio * 100}%`}>
					{@render sourcePanel(session)}
				</div>
				<WorkflowPaneResizer ratio={session.sourceRatio} container={body} onchange={(ratio) => session.setSourceRatio(ratio)} />
				<div class="min-h-0 min-w-0 flex-1">{@render simulationPanel(session)}</div>
			</div>
		{:else}
			<WorkflowPaneTabs
				panes={[{ id: 'source', label: m.workflow_pane_source() }, { id: 'simulation', label: m.workflow_pane_simulation() }] as const}
				value={session.pane} onchange={(pane: WorkflowEditorPane) => session.setPane(pane)}>
				{#snippet panel(pane)}
					{#if pane === 'source'}{@render sourcePanel(session)}
					{:else}{@render simulationPanel(session)}{/if}
				{/snippet}
			</WorkflowPaneTabs>
		{/if}
	{/if}
</div>
