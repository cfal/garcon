<script lang="ts">
	import WorkflowResolvedSettings from './WorkflowResolvedSettings.svelte';
	import { UNLIMITED_LAUNCHES } from '$lib/workflows/launch/workflow-launch-limit.js';
	import Archive from '@lucide/svelte/icons/archive';
	import CircleStop from '@lucide/svelte/icons/circle-stop';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import X from '@lucide/svelte/icons/x';
	import type { WorkflowObservation, WorkflowSourceRef } from '$shared/workflow-types';
	import { getChatSessions, getWorkflowWorkspace, getWorkspaceCoordinator } from '$lib/context';
	import { appPath } from '$lib/deployment/paths';
	import { workflowOriginHref } from '$lib/workflows/runs/workflow-origin-link.js';
	import { startVisibilityPolling } from '$lib/components/shared/visibility-polling';
	import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
	import {
		WORKFLOW_RUN_POLL_INTERVAL_MS,
		WORKFLOW_TRACE_WINDOW_PAGES,
	} from '$lib/workflows/runs/workflow-run-session.svelte.js';
	import type { WorkflowTraceNode } from '$lib/workflows/trace/workflow-trace-model.js';
	import * as m from '$lib/paraglide/messages.js';
	import { decisionPrompts } from '$lib/workflows/runs/workflow-decision-prompts.svelte.js';
	import WorkflowRunAgain from './WorkflowRunAgain.svelte';
	import WorkflowRunRequests from './WorkflowRunRequests.svelte';
	import WorkflowBudgetDialog from './WorkflowBudgetDialog.svelte';
	import WorkflowConfirmDialog from './WorkflowConfirmDialog.svelte';
	import WorkflowFixtureForm from './WorkflowFixtureForm.svelte';
	import WorkflowRunAdditionForms from './WorkflowRunAdditionForms.svelte';
	import WorkflowPaneTabs from './WorkflowPaneTabs.svelte';
	import WorkflowSourceEditor from './WorkflowSourceEditor.svelte';
	import WorkflowTrace from './WorkflowTrace.svelte';
	import { runActionErrorText, runOriginLabel, runStatusLabel, statusTone } from './workflow-labels.js';
	import { createWorkflowRenderer } from './workflow-surface-renderer.svelte.js';
	import './workflows.css';

	let {
		surfaceId,
		runId,
		presentation,
		visible,
	}: {
		surfaceId: string;
		runId: string;
		presentation: WorkspaceWindowId | 'mobile';
		visible: boolean;
	} = $props();
	const workflows = getWorkflowWorkspace();
	const workspace = getWorkspaceCoordinator();
	const chatSessions = getChatSessions();
	const host = createWorkflowRenderer(() => visible);
	const session = $derived(workflows.run(runId));
	const detail = $derived(session?.detail ?? null);
	const summaryName = $derived(
		chatSessions.workflowRuns.find((summary) => summary.runId === runId)?.name,
	);
	const run = $derived(
		detail?.run && summaryName !== undefined && summaryName !== detail.run.name
			? { ...detail.run, name: summaryName }
			: (detail?.run ?? null),
	);
	const prompts = decisionPrompts(() => visible ? session : null);
	const traceId = $derived(`workflow-run-${presentation}-${runId}`);
	type RunDialog =
		| { kind: 'stop' }
		| { kind: 'archive' }
		| { kind: 'budget' }
		| { kind: 'abandon'; operationId: string; attempt: number };
	let dialog = $state<RunDialog | null>(null);

	$effect(() => {
		const current = session;
		if (!visible || !current) return;
		return startVisibilityPolling({
			intervalMs: WORKFLOW_RUN_POLL_INTERVAL_MS,
			pollImmediately: true,
			poll: () => current.poll(),
		});
	});

	$effect(() => {
		if (
			!visible ||
			(dialog?.kind === 'abandon' && !session?.canAbandonAttempt(dialog.operationId, dialog.attempt))
		) {
			dialog = null;
		}
	});

	function openChat(chatId: string): void {
		if (presentation === 'mobile') void workspace.showChatInCurrentWindow(chatId);
		else void workspace.showChatInWindow(chatId, presentation);
	}

	function showSource(ref: WorkflowSourceRef): void {
		session?.showSource(ref);
	}

	function pendingQuestion(operationId: string) {
		return detail?.pending.find((entry) => entry.operationId === operationId);
	}

	function decisionDraft(operationId: string): WorkflowObservation | undefined {
		const draft = session?.decisionDraft(operationId);
		return draft ? { decision: { choice: draft.choice, fields: { ...draft.fields } } } : undefined;
	}
</script>

{#snippet liveActions(node: WorkflowTraceNode)}
	{#if node.capabilities.kind === 'live' && session}
		{@const capabilities = node.capabilities}
		<div class="space-y-2" data-workflow-live-actions={node.id}>
			{#if node.status === 'unknown'}
				<p class="text-status-warning-foreground">{m.workflow_outcome_unknown_help()}</p>
			{/if}
			{#if capabilities.canDecide}
				{@const question = pendingQuestion(node.id)}
				{#if question?.pendingBypass}
					{@const settings = question.pendingBypass}
					<p>{m.workflow_provider_bypass_notice()}</p>
					<WorkflowResolvedSettings settings={question.pendingBypass} />
					<button type="button" class="workflow-button workflow-button-primary" disabled={session.actionsLocked}
						onclick={() => void session.approveBypass(node.id, settings)}>{m.workflow_submit_bypass()}</button>
				{:else}
					<h4 class="whitespace-pre-wrap break-words text-sm font-semibold">{question?.prompt ?? prompts.get(node.actionId) ?? m.workflow_decision_help()}</h4>
					{#key node.id}
						<WorkflowFixtureForm
							liveDecision
							formId={`${traceId}-decide-${node.id}`}
							accepts={['decision']}
							choices={question?.choices ?? []}
							initial={decisionDraft(node.id)}
							submitLabel={m.workflow_decide_submit()}
							disabled={session.actionsLocked}
							ondecisiondraft={(draft) => session.saveDecisionDraft(node.id, draft)}
							onsubmit={(observation) => {
								if ('decision' in observation) {
									void session.decide(node.id, observation.decision.choice, observation.decision.fields);
								}
							}}
						/>
					{/key}
				{/if}
			{/if}
			<div class="flex flex-wrap gap-1.5">
				{#if capabilities.retryAttempt !== null}
					{@const attempt = capabilities.retryAttempt}
					<button
						type="button"
						class="workflow-button"
						disabled={session.actionsLocked}
						onclick={() => void session.retry(node.id, attempt)}>{m.workflow_retry()}</button
					>
				{/if}
				{#if capabilities.abandonAttempt !== null}
					{@const attempt = capabilities.abandonAttempt}
					<button
						type="button"
						class="workflow-button"
						disabled={session.actionsLocked}
						onclick={() => (dialog = { kind: 'abandon', operationId: node.id, attempt })}
						>{m.workflow_abandon()}</button
					>
				{/if}
			</div>
			{#key node.id}
				<WorkflowRunAdditionForms {session} {node} />
			{/key}
		</div>
	{/if}
{/snippet}

<div
	class="flex h-full min-h-0 flex-col bg-background"
	style:display={visible ? undefined : 'none'}
	data-workflow-run-surface={surfaceId}
>
	{#if !workflows.ownerReady}
		<div class="grid h-full place-items-center text-sm text-muted-foreground" role="status">
			{m.workflow_loading()}
		</div>
	{:else if !session}
		<div class="grid h-full place-items-center text-sm text-muted-foreground">
			<div class="text-center">
				<p>{m.workflow_run_unavailable()}</p>
				<button type="button" class="workflow-button mt-3" onclick={() => void workspace.closeSurface(surfaceId)}>
					<X class="h-3.5 w-3.5" aria-hidden="true" />{m.workspace_close_view()}
				</button>
			</div>
		</div>
	{:else}
		<header class="flex shrink-0 flex-wrap items-center gap-2 border-b border-border px-3 py-1.5 text-xs">
			<h2 class="min-w-0 truncate text-sm font-semibold">{run?.name ?? m.workflow_run_surface()}</h2>
			{#if run}
				<span class="flex items-center gap-1" role="status" data-workflow-run-status={run.status}>
					<span class="workflow-status-shape" data-tone={statusTone(run.status)} aria-hidden="true"></span>
					{runStatusLabel(run.status)}
				</span>
				{#if run.published}<span class="text-muted-foreground">{m.workflow_launch_revision({ revision: run.published.revision })}</span>{/if}
				<span class="workflow-badge" data-workflow-run-origin={run.origin.kind}>{runOriginLabel(run.origin.kind)}</span>
				{#if run.archived}<span class="workflow-badge">{m.workflow_run_archived()}</span>{/if}
			{/if}
			{#if detail && detail.budget.maxLaunches !== UNLIMITED_LAUNCHES}
				<span class="text-muted-foreground">
					{m.workflow_budget_usage({ used: detail.budget.launchesUsed, max: detail.budget.maxLaunches })}
				</span>
			{/if}
			<div class="ml-auto flex flex-wrap items-center gap-1.5">
				{#if !session.active && visible && run?.published && detail && session.bundle}
					{#key runId}
						<WorkflowRunAgain
							previousInputs={detail.inputs}
							previousTarget={detail.launchTarget}
							previousBudget={detail.launchBudget}
							{run}
							published={run.published}
							bundle={session.bundle}
							{presentation}
						/>
					{/key}
				{/if}
				<button
					type="button"
					class="workflow-button"
					aria-label={m.workflow_refresh()}
					title={m.workflow_refresh()}
					disabled={session.loading}
					onclick={() => void session.refresh()}><RefreshCw class="h-3.5 w-3.5" aria-hidden="true" /></button
				>
				{#if session.active || (run?.status === 'failed' && !run.archived && detail && !detail.outstanding.canArchive)}
					{#if session.active && detail && detail.budget.maxLaunches !== UNLIMITED_LAUNCHES}
						<button type="button" class="workflow-button" disabled={session.actionsLocked} onclick={() => (dialog = { kind: 'budget' })}>
							{m.workflow_budget_extend()}
						</button>
					{/if}
					<button
						type="button"
						class="workflow-button"
						disabled={session.stopping}
						onclick={() => (dialog = { kind: 'stop' })}
						data-workflow-stop
						><CircleStop class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_stop()}</button
					>
				{:else if session.canArchive}
					<button type="button" class="workflow-button" disabled={session.actionsLocked} onclick={() => (dialog = { kind: 'archive' })}
						><Archive class="h-3.5 w-3.5" aria-hidden="true" />{m.workflow_archive()}</button
					>
				{/if}
			</div>
		</header>
		{#if detail?.diagnostic}
			{@const diagnostic = detail.diagnostic}
			<div
				role={diagnostic.severity === 'error' ? 'alert' : 'status'}
				class="flex shrink-0 flex-wrap items-center gap-2 border-b border-status-warning-border bg-status-warning px-3 py-1.5 text-xs text-status-warning-foreground"
				data-workflow-run-diagnostic={diagnostic.code}
			>
				<span class="min-w-0 flex-1">{diagnostic.message}</span>
				{#if diagnostic.source && session.canShowSource(diagnostic.source)}
					{@const source = diagnostic.source}
					<button type="button" class="workflow-button" onclick={() => showSource(source)}
						>{m.workflow_inspector_show_source()}</button
					>
				{/if}
			</div>
		{:else if run?.status === 'needs-attention'}
			<p
				role="status"
				class="shrink-0 border-b border-status-warning-border bg-status-warning px-3 py-1.5 text-xs text-status-warning-foreground"
			>
				{m.workflow_run_needs_attention()}
			</p>
		{/if}
		{#if session.traceStale}
			<p role="status" class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-status-warning-foreground" data-workflow-trace-stale>
				{m.workflow_run_trace_stale()}
			</p>
		{/if}
		{#if !session.active && session.unresolvedUnknownAttempts > 0}
			<p role="status" class="shrink-0 border-b border-status-warning-border bg-status-warning px-3 py-1.5 text-xs text-status-warning-foreground" data-workflow-unknown-outstanding>
				{detail?.outstanding.canAbandon
					? m.workflow_run_unknown_outstanding_abandonable({ count: session.unresolvedUnknownAttempts })
					: m.workflow_run_unknown_outstanding({ count: session.unresolvedUnknownAttempts })}
			</p>
		{/if}
		{#if detail?.pendingTruncated}
			<p role="status" class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-muted-foreground" data-workflow-pending-truncated>
				{m.workflow_run_pending_truncated()}
			</p>
		{/if}
		{#if session.loadError}
			<p role="alert" class="shrink-0 border-b border-border px-3 py-1.5 text-xs text-destructive">
				{m.workflow_run_load_failed({ detail: session.loadError })}
			</p>
		{/if}
		{#if session.actionError && session.actionError.action !== 'extend-budget'}
			<div role="alert" class="flex shrink-0 items-start gap-2 border-b border-border px-3 py-1.5 text-xs text-destructive">
				<span class="flex-1">
					{runActionErrorText(session.actionError)}
				</span>
				<button type="button" class="workflow-button" onclick={() => session.dismissActionError()}
					>{m.workflow_dismiss()}</button
				>
			</div>
		{/if}
		{#if run?.origin.kind === 'schedule'}
			{@const origin = run.origin}
			<div class="flex flex-wrap items-center gap-2 border-b border-border px-3 py-1 text-xs text-muted-foreground">
				{m.workflow_run_schedule_evidence({ id: run.origin.scheduleId, slot: run.origin.slotUtc })}
				<a href={appPath(workflowOriginHref(origin))} class="workflow-button">{m.workflow_open_schedule()}</a>
			</div>
		{/if}
		{#if detail?.result !== undefined}
			<details open class="max-h-[30%] shrink-0 overflow-auto border-b border-border p-3 text-sm" data-workflow-result>
				<summary class="cursor-pointer font-medium">{m.workflow_run_result()}</summary>
				<pre class="mt-2 whitespace-pre-wrap break-words text-xs">{typeof detail.result === 'string' ? detail.result : JSON.stringify(detail.result, null, 2)}</pre>
			</details>
		{:else if session.active}
			<WorkflowRunRequests {session} {openChat} />
		{/if}
		<WorkflowPaneTabs panes={[{ id: 'trace', label: m.workflow_pane_trace() }, { id: 'source', label: m.workflow_pane_pinned_source() }] as const}
			value={session.pane} onchange={(pane) => session.setPane(pane)}>
			{#snippet panel(pane)}
			{#if pane === 'trace'}
				{#if session.hasMoreTrace || session.hasNextTraceWindow || session.traceWindowIndex > 0}
					<div class="flex flex-wrap items-center gap-2 border-b border-border px-3 py-1 text-xs" data-workflow-trace-pages>
						{#if session.traceWindowIndex > 0}
							<button
								type="button"
								class="workflow-button"
								disabled={!session.hasPreviousTraceWindow}
								onclick={() => void session.showPreviousTraceWindow()}>{m.workflow_trace_previous_window()}</button
							>
							<span role="status" class="text-muted-foreground"
								>{m.workflow_trace_window({ page: session.traceWindowIndex * WORKFLOW_TRACE_WINDOW_PAGES + 1 })}</span
							>
						{/if}
						{#if session.hasMoreTrace}
							<button type="button" class="workflow-button" onclick={() => void session.loadMoreTrace()}
								>{m.workflow_trace_load_more()}</button
							>
						{:else if session.hasNextTraceWindow}
							<button type="button" class="workflow-button" onclick={() => void session.showNextTraceWindow()}
								>{m.workflow_trace_next_window()}</button
							>
						{/if}
					</div>
				{/if}
				<div class="min-h-0 flex-1"><WorkflowTrace
					model={session.model}
					viewState={session.traceView}
					{visible}
					{traceId}
					onShowSource={session.bundle ? showSource : undefined}
					onOpenChat={openChat}
					actions={liveActions}
				/></div>
			{:else}
				<div class="flex h-full min-h-0 flex-col">
					{#if session.bundle}
						<label class="flex shrink-0 items-center gap-2 border-b border-border px-3 py-1 text-xs">
							<span class="text-muted-foreground">{m.workflow_source_file()}</span>
							<select
								class="workflow-input"
								value={session.selectedFile ?? ''}
								onchange={(event) => session.selectFile(event.currentTarget.value)}
							>
								{#each Object.keys(session.bundle.files).sort() as path (path)}
									<option value={path}>{path}</option>
								{/each}
							</select>
							<span class="text-muted-foreground">{m.workflow_source_read_only()}</span>
						</label>
					{:else if session.bundleError}
						<p role="alert" class="px-3 py-2 text-xs text-destructive">{session.bundleError}</p>
					{/if}
					<div class="min-h-0 flex-1">
						{#if session.sourceView}
							{#key session.sourceView}
								<WorkflowSourceEditor
									view={session.sourceView}
									{host}
									label={m.workflow_pinned_source_label()}
								/>
							{/key}
						{/if}
					</div>
				</div>
			{/if}
			{/snippet}
		</WorkflowPaneTabs>
	{/if}
</div>

{#if visible && session && dialog}
	{#if dialog.kind === 'stop'}
		<WorkflowConfirmDialog
			title={m.workflow_stop_title()}
			description={m.workflow_stop_description()}
			confirmLabel={m.workflow_stop()}
			destructive
			onconfirm={() => session.stop()}
			onclose={() => (dialog = null)}
		/>
	{:else if dialog.kind === 'archive'}
		<WorkflowConfirmDialog
			title={m.workflow_archive_title()}
			description={m.workflow_archive_description()}
			confirmLabel={m.workflow_archive()}
			onconfirm={() => session.archive()}
			onclose={() => (dialog = null)}
		/>
	{:else if dialog.kind === 'abandon'}
		{@const target = dialog}
		<WorkflowConfirmDialog
			title={m.workflow_abandon_title()}
			description={m.workflow_abandon_description()}
			confirmLabel={m.workflow_abandon()}
			destructive
			onconfirm={() => session.abandon(target.operationId, target.attempt)}
			onclose={() => (dialog = null)}
		/>
	{:else if dialog.kind === 'budget' && detail}
		<WorkflowBudgetDialog
			{session}
			launchesUsed={detail.budget.launchesUsed}
			maxLaunches={detail.budget.maxLaunches}
			onclose={() => (dialog = null)}
		/>
	{/if}
{/if}
