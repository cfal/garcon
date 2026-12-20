<script lang="ts">
	import { Tabs } from 'bits-ui';
	import type { WorkflowSourceRef } from '$shared/workflow-types';
	import { getWorkflowWorkspace } from '$lib/context';
	import type { WorkflowEditorPane } from '$lib/workflows/drafts/workflow-draft-storage.js';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import WorkflowEditorHeading from './WorkflowEditorHeading.svelte';
	import WorkflowEditorStatusBar from './WorkflowEditorStatusBar.svelte';
	import WorkflowEditorToolbar from './WorkflowEditorToolbar.svelte';
	import WorkflowManifestPanel from './WorkflowManifestPanel.svelte';
	import WorkflowSimulationPanel from './WorkflowSimulationPanel.svelte';
	import WorkflowSourceEditor from './WorkflowSourceEditor.svelte';
	import WorkflowSourceTools from './WorkflowSourceTools.svelte';
	import { retainedLayoutWidth } from './workflow-layout-width.js';
	import { createWorkflowRenderer } from './workflow-surface-renderer.svelte.js';
	import './workflows.css';

	const WIDE_SIMULATION_PX = 640;
	const EDITOR_PANES = ['source', 'simulation'] as const satisfies readonly WorkflowEditorPane[];
	const TAB_CLASS =
		'flex h-11 min-w-0 flex-1 items-center justify-center border-b-2 border-transparent px-4 text-sm font-medium text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring data-[state=active]:border-primary data-[state=active]:font-semibold data-[state=active]:text-foreground';

	let {
		surfaceId,
		draftId,
		presentation,
		visible,
		heading = 'inline',
	}: {
		surfaceId: string;
		draftId: string;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
		heading?: 'inline' | 'external';
	} = $props();
	const workflows = getWorkflowWorkspace();
	const host = createWorkflowRenderer(() => visible);
	const session = $derived(workflows.draft(draftId));
	let width = $state(0);
	const stacked = $derived(presentation === 'mobile' || width < WIDE_SIMULATION_PX);
	const traceId = $derived(`workflow-${presentation}-${draftId}`);

	function showSourceRef(ref: WorkflowSourceRef): void {
		session?.showSource(ref, presentation);
	}
</script>

{#snippet sourcePanel(draft: NonNullable<typeof session>)}
	{#if visible}<WorkflowSourceTools session={draft} onShowSource={showSourceRef} />{/if}
	<div class="min-h-0 flex-1">
		{#if draft.manifest}
			<WorkflowManifestPanel
				manifest={draft.manifest}
				onOpenFile={(path) =>
					draft.showSource({ bundleDigest: '', relativeFile: path, line: 1 }, presentation)}
			/>
		{:else}
			<WorkflowSourceEditor
				view={draft.view}
				{host}
				primary
				wrapNarrow
				label={m.workflow_source_label()}
			/>
		{/if}
	</div>
	<WorkflowEditorStatusBar session={draft} onNavigate={showSourceRef} />
{/snippet}

{#snippet simulationPanel(draft: NonNullable<typeof session>)}
	<WorkflowSimulationPanel
		session={draft}
		{visible}
		{traceId}
		{stacked}
		onShowSource={showSourceRef}
	/>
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
		<p
			class="grid h-full place-items-center px-4 text-center text-sm text-muted-foreground"
			role="status"
		>
			{m.workflow_draft_unavailable()}
		</p>
	{:else}
		{#if heading === 'inline'}
			<div class="shrink-0 border-b border-border px-3 py-1.5">
				<WorkflowEditorHeading {draftId} />
			</div>
		{/if}
		<Tabs.Root
			class="flex min-h-0 flex-1 flex-col"
			value={session.pane}
			onValueChange={(next) => {
				const pane = EDITOR_PANES.find((candidate) => candidate === next);
				if (pane) session.setPane(pane);
			}}
		>
			<WorkflowEditorToolbar {session} {presentation} {visible}>
				<Tabs.List
					class="flex w-full shrink-0 items-center sm:order-first sm:w-56 sm:basis-auto"
					aria-label={m.workflow_editor_tabs_label()}
				>
					{#each EDITOR_PANES as pane (pane)}
						<Tabs.Trigger value={pane} class={TAB_CLASS} data-workflow-editor-tab={pane}>
							{pane === 'source'
								? m.workflow_editor_tab_editor()
								: m.workflow_editor_tab_simulate()}
						</Tabs.Trigger>
					{/each}
				</Tabs.List>
			</WorkflowEditorToolbar>
			{#each EDITOR_PANES as pane (pane)}
				<Tabs.Content
					value={pane}
					class="flex min-h-0 flex-1 flex-col"
					data-workflow-editor-pane={pane}
				>
					{#if session.pane === pane}
						{#if pane === 'source'}{@render sourcePanel(session)}{:else}{@render simulationPanel(
								session,
							)}{/if}
					{/if}
				</Tabs.Content>
			{/each}
		</Tabs.Root>
	{/if}
</div>
