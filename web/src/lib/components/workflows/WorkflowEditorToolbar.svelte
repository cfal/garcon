<script lang="ts">
	import { untrack } from 'svelte';
	import type { Snippet } from 'svelte';
	import Play from '@lucide/svelte/icons/play';
	import Save from '@lucide/svelte/icons/save';
	import {
		getNotifications,
		getWorkflowWorkspace,
		getWorkspaceContext,
		getWorkspaceCoordinator,
	} from '$lib/context';
	import type { WorkflowDraftSession } from '$lib/workflows/drafts/workflow-draft-session.svelte.js';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import { WorkflowEditorLaunchState } from './workflow-editor-launch-state.svelte.js';
	import { workflowEditorStatus } from './workflow-editor-status.js';
	import { retainedLayoutWidth } from './workflow-layout-width.js';
	import WorkflowRunDefaults from './WorkflowRunDefaults.svelte';
	import WorkflowSaveDialog from './WorkflowSaveDialog.svelte';
	import WorkflowSavedLaunch from './WorkflowSavedLaunch.svelte';

	const COMPACT_TOOLS_PX = 344;

	let {
		session,
		presentation,
		visible,
		children,
	}: {
		session: WorkflowDraftSession;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
		children?: Snippet;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const notifications = getNotifications();
	const workspaceContext = getWorkspaceContext();
	const launch = new WorkflowEditorLaunchState({
		workflows,
		workspace,
		notifications,
		session: () => session,
		presentation: () => presentation,
		visible: () => visible,
	});
	const dirty = $derived(session.hasUnsavedChanges);
	const canSave = $derived(dirty && session.canSave);
	const canRun = $derived(!launch.preparing && (dirty ? session.canSave : launch.canRun));
	const status = $derived(workflowEditorStatus(session));
	const runDefaultsExecutor = $derived(
		session.manifest?.executorId ?? workspaceContext.current?.executorId ?? 'local',
	);
	const saveTitle = $derived.by(() => {
		if (!dirty || session.publishing || session.canSave) return undefined;
		return status.kind === 'ok' ? m.workflow_editor_action_unsaved() : status.text;
	});
	let toolsWidth = $state(0);
	const compactTools = $derived(toolsWidth > 0 && toolsWidth < COMPACT_TOOLS_PX);

	$effect(() => {
		workflows.ownerEpoch;
		untrack(() => launch.syncOwner());
	});

	$effect(() => {
		session;
		untrack(() => launch.syncSession());
	});

	$effect(() => {
		if (!visible) launch.reset();
	});

	$effect(() => () => launch.dispose());
</script>

<div class="flex shrink-0 flex-col" data-workflow-editor-toolbar>
	<div class="flex shrink-0 flex-wrap items-center border-b border-border">
		<div
			class="flex min-w-0 flex-1 flex-wrap items-center gap-1.5 px-3 py-2 max-sm:basis-full sm:justify-end sm:py-1.5"
			data-workflow-editor-tools
			data-workflow-tools-compact={compactTools}
			{@attach retainedLayoutWidth((next) => (toolsWidth = next))}
		>
			<div class="min-w-0 {compactTools ? '[&_svg]:hidden' : ''}">
				<WorkflowRunDefaults
					defaults={session.runDefaults}
					program={session.validation.result?.response.program}
					executorId={runDefaultsExecutor}
					onchange={(value) => session.setRunDefaults(value)}
				/>
			</div>
			<button
				type="button"
				class="workflow-button"
				disabled={!canSave}
				title={saveTitle}
				onclick={() => launch.save()}
				data-workflow-save
			>
				{#if !compactTools}<Save class="h-3.5 w-3.5" aria-hidden="true" />{/if}
				{m.workflow_editor_action_save()}
			</button>
			<button
				type="button"
				class="workflow-button workflow-button-primary ms-auto shrink-0"
				disabled={!canRun}
				onclick={() => launch.run()}
				data-workflow-run
				data-workflow-run-mode={dirty ? 'save-and-run' : 'run'}
			>
				{#if !compactTools}<Play class="h-3.5 w-3.5" aria-hidden="true" />{/if}
				{dirty ? m.workflow_editor_action_save_and_run() : m.workflow_editor_action_run()}
			</button>
		</div>
		{@render children?.()}
	</div>

	{#if launch.preparing}
		<p
			role="status"
			class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-muted-foreground"
			data-workflow-preparing
		>
			{m.workflow_editor_action_preparing()}
		</p>
	{/if}

	{#if launch.staleHead}
		{@const stale = launch.staleHead}
		<div
			class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-1.5 text-xs"
			role="status"
			data-workflow-stale-head
			data-workflow-stale-latest={stale.latest.revision}
		>
			<span class="min-w-0 flex-1">{m.workflow_editor_action_stale_head()}</span>
			<button
				type="button"
				class="workflow-button"
				onclick={() => void launch.reloadLatest()}
				data-workflow-reload-latest
			>
				{m.workflow_editor_action_reload_latest()}
			</button>
			<button
				type="button"
				class="workflow-button"
				disabled={!session.canSave || session.publishing}
				onclick={() => launch.saveAsCopyDialog()}
				data-workflow-stale-save-copy
			>
				{m.workflow_editor_action_save_copy()}
			</button>
			<button
				type="button"
				class="workflow-button"
				onclick={() => launch.runEarlierSave()}
				data-workflow-run-this-save
			>
				{m.workflow_editor_action_run_this_save()}
			</button>
			<button
				type="button"
				class="workflow-button"
				onclick={() => launch.dismissStaleHead()}
				data-workflow-dismiss-stale
			>
				{m.workflow_dismiss()}
			</button>
		</div>
	{/if}

	{#if launch.prepareError}
		<p
			role="alert"
			class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
			data-workflow-prepare-error
		>
			{m.workflow_editor_action_prepare_failed({ detail: launch.prepareError })}
		</p>
	{:else if launch.prepareUnavailable}
		<p
			role="alert"
			class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
			data-workflow-prepare-error
		>
			{m.workflow_editor_action_prepare_unavailable()}
		</p>
	{:else if launch.prepareInvalid}
		<p
			role="alert"
			class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
			data-workflow-prepare-error
		>
			{m.workflow_editor_action_prepare_invalid()}
		</p>
	{:else if launch.prepareChanged}
		<p
			role="alert"
			class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive"
			data-workflow-prepare-error
		>
			{m.workflow_editor_action_prepare_changed()}
		</p>
	{/if}

	{#if launch.notice === 'not-launched'}
		<p
			role="alert"
			class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-status-warning-foreground"
			data-workflow-run-not-current
		>
			{m.workflow_editor_action_not_launched()}
		</p>
	{/if}
</div>

{#if visible && launch.saveDialogOpen}
	<WorkflowSaveDialog
		{session}
		asCopy={launch.saveAsCopy}
		onclose={() => launch.closeSaveDialog()}
		onsaved={(definition, current) => launch.definitionSaved(definition, current)}
	/>
{:else if visible && launch.savedLaunch}
	{@const preparedLaunch = launch.savedLaunch}
	{#key preparedLaunch}
		<WorkflowSavedLaunch
			prepared={preparedLaunch.prepared}
			earlier={preparedLaunch.earlier}
			onstarted={preparedLaunch.onstarted}
			onclose={() => launch.closeSavedLaunch()}
		/>
	{/key}
{/if}
