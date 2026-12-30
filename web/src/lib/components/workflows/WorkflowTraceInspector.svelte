<script lang="ts">
	import WorkflowResolvedSettings from './WorkflowResolvedSettings.svelte';
	import { liveWorkflowChatId } from '$shared/workflow-types';
	import type { Snippet } from 'svelte';
	import type { WorkflowCause, WorkflowSourceRef } from '$shared/workflow-types';
	import type {
		WorkflowTraceModel,
		WorkflowTraceNode,
	} from '$lib/workflows/trace/workflow-trace-model.js';
	import type { WorkflowTraceViewState } from '$lib/workflows/trace/workflow-trace-view-state.svelte.js';
	import * as m from '$lib/paraglide/messages.js';
	import {
		operationBranchLabel,
		operationKindLabel,
		operationLabel,
		operationStatusLabel,
	} from './workflow-labels.js';

	const MAX_INSPECTOR_TEXT = 20_000;

	let {
		model,
		viewState,
		onShowSource,
		onOpenChat,
		actions,
	}: {
		model: WorkflowTraceModel;
		viewState: WorkflowTraceViewState;
		onShowSource?: (ref: WorkflowSourceRef) => void;
		onOpenChat?: (chatId: string) => void;
		actions?: Snippet<[WorkflowTraceNode]>;
	} = $props();

	const node = $derived(viewState.selectedId ? (model.byId.get(viewState.selectedId) ?? null) : null);
	const inputsText = $derived(node ? bounded(JSON.stringify(node.operation.data, null, 2)) : '');
	const timerDeadline = $derived.by(() => {
		const value = node?.kind === 'timer' ? node.operation.data.dueAtMs : null;
		if (typeof value !== 'number') return null;
		const date = new Date(value);
		return Number.isNaN(date.getTime()) ? null : date.toISOString();
	});
	const resultText = $derived.by(() => {
		if (!node) return null;
		if (node.resultText !== null) return bounded(node.resultText);
		const result = node.operation.turn ?? node.operation.receipt ?? node.operation.result;
		return result === undefined ? null : bounded(JSON.stringify(result, null, 2));
	});
	const outputCutOff = $derived(
		node?.operation.turn?.kind === 'shell' && node.operation.turn.complete === false,
	);

	function bounded(text: string): string {
		return text.length > MAX_INSPECTOR_TEXT
			? `${text.slice(0, MAX_INSPECTOR_TEXT)}\n${m.workflow_inspector_truncated()}`
			: text;
	}

	function nodeName(id: string): string {
		const target = model.byId.get(id);
		return target ? operationLabel(target) : id;
	}

	function causeText(cause: WorkflowCause): string {
		switch (cause.kind) {
			case 'entry':
				return m.workflow_cause_entry();
			case 'completion':
				return m.workflow_cause_completion({ source: nodeName(cause.operationId) });
			case 'choice':
				return m.workflow_cause_choice({
					source: nodeName(cause.operationId),
					choice: cause.choiceId,
				});
			case 'signal':
				return m.workflow_cause_signal({
					source: nodeName(cause.operationId),
					signal: cause.signalId,
					key: cause.itemKey,
				});
			case 'join':
				return m.workflow_cause_join({ group: cause.groupId, count: cause.memberRefs.length });
		}
	}

	function causeTarget(cause: WorkflowCause): string | null {
		if (cause.kind === 'entry' || cause.kind === 'join') return null;
		return model.byId.has(cause.operationId) ? cause.operationId : null;
	}
</script>

<section
	class="flex h-full min-h-0 flex-col overflow-auto text-xs"
	aria-label={m.workflow_inspector_title()}
	data-workflow-inspector
>
	{#if !node}
		<p class="p-3 text-muted-foreground">{m.workflow_inspector_empty()}</p>
	{:else}
		<header class="border-b border-border px-3 py-2">
			<h3 class="text-sm font-semibold">{operationLabel(node)}</h3>
			<p class="text-muted-foreground">
				{model.origin === 'simulation' ? m.workflow_origin_simulation() : m.workflow_origin_live()}
				· {operationKindLabel(node.kind)} · {operationStatusLabel(node.status, node.awaiting)}
			</p>
			{#if node.operation.answeredBy}
				<p class="break-all" data-workflow-answered-by>{m.workflow_inspector_answered_by({ name: node.operation.answeredBy })}</p>
			{/if}
			{#if node.operation.turn || node.operation.receipt}
				{@const evidence = node.operation.turn ?? node.operation.receipt}
				<p class="break-all">{evidence?.kind} · {evidence?.delivery} · {node.operation.turn?.status ?? m.workflow_receipt()} · {evidence?.turnId}</p>
				{#if node.operation.turn?.error}<p class="text-destructive">{node.operation.turn.error}</p>{/if}
			{/if}
			{#if node.operation.resolvedSettings}
				<details><summary>{m.workflow_preview_details()}</summary>
					<WorkflowResolvedSettings settings={node.operation.resolvedSettings} />
				</details>
			{/if}
		</header>
		{@const pendingDecision = node.capabilities.kind === 'live' && node.capabilities.canDecide}
		{#if actions && pendingDecision}
			<div class="border-b border-border px-3 py-2">{@render actions(node)}</div>
		{/if}
		<dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1.5 px-3 py-2">
			{#if timerDeadline}
				<dt class="text-muted-foreground">{m.workflow_timer_deadline()}</dt>
				<dd><time datetime={timerDeadline}>{timerDeadline}</time></dd>
			{/if}
			<dt class="text-muted-foreground">{m.workflow_inspector_branch()}</dt>
			<dd>{operationBranchLabel(node.branchPath)}</dd>
			<dt class="text-muted-foreground">{m.workflow_inspector_cause()}</dt>
			<dd>
				<ul>
					{#each node.operation.causes as cause, index (index)}
						{@const target = causeTarget(cause)}
						<li>
							{#if target}
								<button
									type="button"
									class="text-left underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
									onclick={() => viewState.select(target)}>{causeText(cause)}</button
								>
							{:else}
								{causeText(cause)}
							{/if}
						</li>
					{:else}
						<li>{m.workflow_cause_entry()}</li>
					{/each}
				</ul>
			</dd>
			{#if node.forkFrom}
				{@const forkFrom = node.forkFrom}
				<dt class="text-muted-foreground">{m.workflow_inspector_fork_source()}</dt>
				<dd>
					{#if model.byId.has(forkFrom)}
						<button
							type="button"
							class="text-left underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
							onclick={() => viewState.select(forkFrom)}>{nodeName(forkFrom)}</button
						>
					{:else}
						{forkFrom}
					{/if}
				</dd>
			{/if}
			{#if node.source}
				{@const source = node.source}
				<dt class="text-muted-foreground">{m.workflow_inspector_source()}</dt>
				<dd class="flex flex-wrap items-center gap-2">
					<span>{m.workflow_problem_location({ file: source.relativeFile, line: source.line })}</span>
					{#if onShowSource}
						<button
							type="button"
							class="rounded border border-border px-1.5 py-0.5 hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
							onclick={() => onShowSource(source)}>{m.workflow_inspector_show_source()}</button
						>
					{/if}
				</dd>
			{/if}
		</dl>
		{#if actions && !pendingDecision}
			<div class="border-t border-border px-3 py-2">{@render actions(node)}</div>
		{/if}
		<div class="border-t border-border px-3 py-2">
			<h4 class="mb-1 font-medium">{m.workflow_inspector_inputs()}</h4>
			<pre class="max-h-48 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 font-mono">{inputsText}</pre>
		</div>
		<div class="border-t border-border px-3 py-2">
			<h4 class="mb-1 font-medium">{m.workflow_inspector_result()}</h4>
			{#if outputCutOff}
				<p class="mb-1 text-status-warning-foreground" data-workflow-output-cut-off
					>{m.workflow_inspector_output_cut_off()}</p
				>
			{/if}
			{#if resultText !== null}
				<pre class="max-h-64 overflow-auto whitespace-pre-wrap break-words rounded bg-muted p-2 font-mono">{resultText}</pre>
			{:else}
				<p class="text-muted-foreground">{m.workflow_inspector_no_result()}</p>
			{/if}
		</div>
		{#if node.capabilities.kind === 'live' && node.operation.attempts.length > 0}
			<div class="border-t border-border px-3 py-2">
				<h4 class="mb-1 font-medium">{m.workflow_inspector_attempts()}</h4>
				<ul class="space-y-1">
					{#each node.operation.attempts as attempt (attempt.number)}
						{@const chatId = liveWorkflowChatId(attempt.chatId)}
						<li class="flex flex-wrap items-center gap-x-2">
							<span>{m.workflow_attempt_label({ number: attempt.number })}</span>
							<span class="text-muted-foreground">{operationStatusLabel(attempt.status)}</span>
							{#if attempt.reason}
								<span class="min-w-0 basis-full break-words" data-workflow-attempt-reason
									>{attempt.reason}</span
								>
							{/if}
							{#if chatId && onOpenChat}
								<button
									type="button"
									class="rounded border border-border px-1.5 py-0.5 hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
									onclick={() => onOpenChat(chatId)}>{m.workflow_open_chat()}</button
								>
							{/if}
						</li>
					{/each}
				</ul>
			</div>
		{/if}
	{/if}
</section>
