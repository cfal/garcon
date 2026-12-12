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
	const showSource = $derived(wide || session?.pane === 'source');
	const showSimulation = $derived(wide || session?.pane === 'simulation');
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

	function selectPane(pane: WorkflowEditorPane): void {
		session?.setPane(pane);
	}
</script>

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
		{#if !wide}
			<div class="flex shrink-0 border-b border-border" role="tablist" aria-label={m.workflow_panes_label()}>
				{#each [['source', m.workflow_pane_source()], ['simulation', m.workflow_pane_simulation()]] as [pane, label] (pane)}
					<button
						type="button"
						role="tab"
						aria-selected={session.pane === pane}
						class="flex-1 px-3 py-1.5 text-xs font-medium hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
						class:border-b-2={session.pane === pane}
						class:border-primary={session.pane === pane}
						onclick={() => selectPane(pane as WorkflowEditorPane)}>{label}</button
					>
				{/each}
			</div>
		{/if}
		<div class="flex min-h-0 flex-1" bind:this={body}>
			{#if showSource}
				<div
					class="flex min-h-0 min-w-0 flex-col"
					style:flex-basis={wide ? `${session.sourceRatio * 100}%` : '100%'}
					style:flex-grow={wide ? 0 : 1}
				>
					{#if visible}<WorkflowSourceTools {session} onShowSource={showSourceRef} />{/if}
					<div class="min-h-0 flex-1">
						{#if session.manifest}
							<WorkflowManifestPanel
								manifest={session.manifest}
								onOpenFile={(path) =>
									session.showSource({ bundleDigest: '', relativeFile: path, line: 1 }, presentation)}
							/>
						{:else}
							<WorkflowSourceEditor
								view={session.view}
								{host}
								primary
								label={m.workflow_source_label()}
							/>
						{/if}
					</div>
					<div class="max-h-[30%] shrink-0 overflow-auto border-t border-border">
						<WorkflowProblems
							diagnostics={session.validation.diagnostics}
							stale={problemsStale}
							onNavigate={showSourceRef}
						/>
					</div>
				</div>
			{/if}
			{#if wide}
				<WorkflowPaneResizer
					ratio={session.sourceRatio}
					container={body}
					onchange={(ratio) => session.setSourceRatio(ratio)}
				/>
			{/if}
			{#if showSimulation}
				<div class="min-h-0 min-w-0 flex-1">
					<WorkflowSimulationPanel
						{session}
						visible={visible && showSimulation}
						{traceId}
						onShowSource={showSourceRef}
					/>
				</div>
			{/if}
		</div>
	{/if}
</div>
