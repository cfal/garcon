<script lang="ts">
	import { getExecutors } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import * as Dialog from '$lib/components/ui/dialog';
	import ChatDetailsTextField from '../chat/ChatDetailsTextField.svelte';
	import { runOriginLabel, runStatusLabel } from '../workflows/workflow-labels.js';
	import { formatScheduledInstant } from '$lib/scheduling/local-schedule';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import type { WorkflowRunOrigin } from '$shared/workflow-types';

	let {
		runId,
		returnFocusTo,
		controls,
		onclose,
	}: {
		runId: string;
		returnFocusTo: HTMLElement | null;
		controls: SidebarWorkflowControls;
		onclose: () => void;
	} = $props();
	const executors = getExecutors();
	const run = $derived(controls.runs.find((candidate) => candidate.runId === runId));
	const definitionId = $derived(run?.definitionId ?? null);
	const hasProjectPath = $derived(Boolean(run?.projectPath.trim()));
	const executorId = $derived(run?.executorId.trim() ?? '');
	const executorLabel = $derived(
		executorId ? executors.label(executorId) : m.workflow_chosen_later(),
	);
	const facts = $derived.by(() => {
		if (!run) return [];
		const statuses: string[] = [runStatusLabel(run.status)];
		if (run.isPinned) statuses.push(m.sidebar_chat_pinned_status());
		if (run.isArchived) statuses.push(m.sidebar_chat_archived_status());
		const linked = run.linksTruncated
			? `${run.links.length} · ${m.sidebar_workflow_item_more_steps()}`
			: String(run.links.length);
		return [
			{ label: m.sidebar_group_status(), value: statuses.join(' · ') },
			{ label: m.sidebar_run_details_origin(), value: originLabel(run.origin) },
			{ label: m.sidebar_group_executor(), value: executorLabel },
			{
				label: m.sidebar_run_details_last_updated(),
				value: formatScheduledInstant(run.updatedAt),
			},
			{ label: m.sidebar_workflow_item_linked_chats(), value: linked },
		];
	});
	const attentionLabels = $derived.by(() => {
		if (!run) return [];
		const { attention } = run;
		const labels: string[] = [];
		if (attention.running > 0) {
			labels.push(m.sidebar_workflow_item_attention_running({ count: attention.running }));
		}
		if (attention.awaitingDecision > 0) {
			labels.push(
				m.sidebar_workflow_item_attention_awaiting_decision({ count: attention.awaitingDecision }),
			);
		}
		if (attention.failed > 0) {
			labels.push(m.sidebar_workflow_item_attention_failed({ count: attention.failed }));
		}
		if (attention.unknown > 0) {
			labels.push(m.sidebar_workflow_item_attention_unknown({ count: attention.unknown }));
		}
		if (attention.budgetLimited > 0) {
			labels.push(
				m.sidebar_workflow_item_attention_budget_limited({ count: attention.budgetLimited }),
			);
		}
		return labels;
	});

	function originLabel(origin: WorkflowRunOrigin): string {
		if (origin.kind === 'chat') return `${runOriginLabel(origin.kind)} · ${origin.chatId}`;
		if (origin.kind === 'manual') return runOriginLabel(origin.kind);
		return `${runOriginLabel(origin.kind)} · ${m.workflow_run_schedule_evidence({
			id: origin.scheduleId,
			slot: origin.slotUtc,
		})}`;
	}

	function ownedChatName(chatId: string): string {
		return controls.chatTitle(chatId).trim() || m.sidebar_chats_unnamed();
	}

	function handleOpenChange(open: boolean): void {
		if (!open) onclose();
	}

	function handleCloseAutoFocus(event: Event): void {
		if (!returnFocusTo?.isConnected) return;
		event.preventDefault();
		returnFocusTo.focus({ preventScroll: true });
	}
</script>

{#snippet plainFact(label: string, value: string)}
	<div class="space-y-1">
		<div class="text-sm font-medium">{label}</div>
		<div class="text-sm text-muted-foreground">{value}</div>
	</div>
{/snippet}

<Dialog.Root open onOpenChange={handleOpenChange}>
	<Dialog.Content
		class="max-w-2xl overflow-hidden p-0 sm:max-h-[calc(var(--app-height,100dvh)*0.85)]"
		data-sidebar-run-details={runId}
		onCloseAutoFocus={handleCloseAutoFocus}
	>
		<Dialog.Header class="min-w-0 max-w-full overflow-hidden px-6 pt-6 pb-1 pr-12">
			<Dialog.Title class="block min-w-0 max-w-full truncate">
				{run?.name || m.workflow_run_surface()}
			</Dialog.Title>
		</Dialog.Header>
		{#if run}
			<div
				class="min-w-0 max-h-[65vh] overflow-y-auto overflow-x-hidden px-6 pt-1 pb-6 sm:max-h-[60vh]"
			>
				<div class="min-w-0 space-y-4">
					<div data-sidebar-run-details-id={run.runId}>
						<ChatDetailsTextField
							label={m.sidebar_run_details_run_id()}
							value={run.runId}
							surfaceClass="min-h-12 max-h-24"
						/>
					</div>
					{#if definitionId === null}
						{@render plainFact(m.sidebar_run_details_definition_id(), m.workflow_run_unsaved())}
					{:else}
						<ChatDetailsTextField
							label={m.sidebar_run_details_definition_id()}
							value={definitionId}
							surfaceClass="min-h-12 max-h-24"
						/>
					{/if}
					{#if hasProjectPath}
						<ChatDetailsTextField
							label={m.sidebar_details_project_path()}
							value={run.projectPath}
							surfaceClass="min-h-12 max-h-24"
						/>
					{:else}
						{@render plainFact(m.sidebar_details_project_path(), m.workflow_chosen_later())}
					{/if}
					<dl class="space-y-3">
						{#each facts as fact (fact.label)}
							<div class="min-w-0 space-y-1">
								<dt class="text-sm font-medium">{fact.label}</dt>
								<dd class="break-words text-sm text-muted-foreground [overflow-wrap:anywhere]">
									{fact.value}
								</dd>
							</div>
						{/each}
					</dl>
					{#if run.ownedChatIds.length}
						{@const ownedLabel = m.sidebar_run_details_owned_chats({
							count: run.ownedChatIds.length,
						})}
						<section class="min-w-0 space-y-2">
							<h3 class="text-sm font-medium">{ownedLabel}</h3>
							<ol
								aria-label={ownedLabel}
								class="max-h-[35dvh] min-w-0 divide-y divide-border overflow-y-auto overscroll-contain border-y border-border"
							>
								{#each run.ownedChatIds as chatId (chatId)}
									<svelte:boundary>
										<li class="min-w-0 py-3 text-sm" data-sidebar-run-details-chat={chatId}>
											<bdi class="block min-w-0 break-words font-medium [overflow-wrap:anywhere]">
												{ownedChatName(chatId)}
											</bdi>
											<span class="mt-1 block break-all font-mono text-xs text-muted-foreground">
												{chatId}
											</span>
										</li>
										{#snippet failed()}
											<li
												class="py-3 text-sm text-muted-foreground"
												data-sidebar-run-details-chat-failed={chatId}
											>
												{m.sidebar_details_unavailable()}
											</li>
										{/snippet}
									</svelte:boundary>
								{/each}
							</ol>
						</section>
					{/if}
					{#if attentionLabels.length}
						<div class="space-y-1">
							<div class="text-sm font-medium">{m.workflow_inspector_attempts()}</div>
							<div class="flex min-w-0 flex-wrap gap-x-3 gap-y-1 text-sm text-muted-foreground">
								{#each attentionLabels as label (label)}
									<span>{label}</span>
								{/each}
							</div>
						</div>
					{/if}
				</div>
			</div>
		{:else}
			<div role="status" class="px-6 py-6 text-sm text-muted-foreground">
				{m.workflow_run_unavailable()}
			</div>
		{/if}
	</Dialog.Content>
</Dialog.Root>
