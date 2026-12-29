<script lang="ts">
	import ChatSummary from '../../chat/ChatSummary.svelte';
	import SidebarChatStateBadge from '../SidebarChatStateBadge.svelte';
	import { runOriginLabel, runStatusLabel } from '../../workflows/workflow-labels.js';
	import Ban from '@lucide/svelte/icons/ban';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import CircleStop from '@lucide/svelte/icons/circle-stop';
	import CircleX from '@lucide/svelte/icons/circle-x';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import { formatCompactProjectPath } from '$lib/project-paths/compact-project-path';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp.js';
	import { cn } from '$lib/utils/cn';
	import * as m from '$lib/paraglide/messages.js';
	import type { ChatSearchResult, ChatSearchSnippetRole } from '$shared/chat-search';
	import type { WorkflowRunStatus } from '$shared/workflow-types';
	import type { SidebarSearchResult } from '$lib/sidebar/search/search-result-order.js';
	import { SEARCH_RESULT_ROW_HEIGHT } from './sidebar-search-results';

	interface SidebarSearchResultRowProps {
		result: SidebarSearchResult;
		rowHeight?: number;
		index: number;
		transcriptMatch?: ChatSearchResult;
		currentTime: Date;
		isHighlighted: boolean;
		onSelectChat: (chatId: string) => void;
		onSelectRun?: (runId: string) => void;
		onHighlightChange: (index: number) => void;
	}

	let {
		result,
		rowHeight = SEARCH_RESULT_ROW_HEIGHT,
		index,
		transcriptMatch,
		currentTime,
		isHighlighted,
		onSelectChat,
		onSelectRun,
		onHighlightChange,
	}: SidebarSearchResultRowProps = $props();

	let firstTranscriptSnippet = $derived(
		result.kind === 'chat' ? (transcriptMatch?.snippets[0] ?? null) : null,
	);
	let runTimestamp = $derived(
		result.kind === 'workflow-run' && result.run.status !== 'running'
			? formatRelativeTimestamp(result.run.updatedAt, currentTime)
			: null,
	);

	function roleLabel(role: ChatSearchSnippetRole): string {
		if (role === 'user') return m.sidebar_search_role_user();
		if (role === 'assistant') return m.sidebar_search_role_assistant();
		if (role === 'tool') return m.sidebar_search_role_tool();
		return m.sidebar_search_role_system();
	}

	function selectResult(): void {
		if (result.kind === 'chat') onSelectChat(result.chat.id);
		else onSelectRun?.(result.run.runId);
	}
</script>

{#snippet runStatusIcon(status: WorkflowRunStatus)}
	{#if status === 'running'}
		<LoaderCircle class="size-3.5 shrink-0 text-status-processing-foreground" aria-hidden="true" />
	{:else if status === 'awaiting-decision' || status === 'needs-attention'}
		<TriangleAlert class="size-3.5 shrink-0 text-status-warning" aria-hidden="true" />
	{:else if status === 'completed'}
		<CircleCheck class="size-3.5 shrink-0 text-status-success-foreground" aria-hidden="true" />
	{:else if status === 'failed'}
		<CircleX class="size-3.5 shrink-0 text-status-error-foreground" aria-hidden="true" />
	{:else if status === 'stopped'}
		<CircleStop class="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
	{:else}
		<Ban class="size-3.5 shrink-0 text-status-error-foreground" aria-hidden="true" />
	{/if}
{/snippet}

<button
	data-search-index={index}
	data-search-result-kind={result.kind}
	data-sidebar-workflow-run={result.kind === 'workflow-run' ? result.run.runId : undefined}
	type="button"
	role="option"
	aria-selected={isHighlighted}
	class={cn(
		'h-full min-w-0 w-full bg-transparent px-3 py-1.5 text-left font-normal transition-colors duration-150',
		isHighlighted ? 'bg-accent text-accent-foreground' : 'hover:bg-accent/40',
	)}
	style={`min-height:${rowHeight}px;`}
	onclick={selectResult}
	onmouseenter={() => onHighlightChange(index)}
>
	{#if result.kind === 'chat'}
		<ChatSummary
			session={result.chat}
			variant="sidebar"
			isSelected={isHighlighted}
			suppressUnread={false}
			{currentTime}
			showTimestamp={true}
		/>
		{#if firstTranscriptSnippet}
			<div
				class={cn(
					'mt-1.5 flex min-w-0 items-center gap-1.5 text-[12px] leading-[1.25]',
					isHighlighted ? 'text-accent-foreground/80' : 'text-muted-foreground',
				)}
				data-slot="transcript-search-snippet"
			>
				<span
					class={cn(
						'shrink-0 rounded border px-1 py-0 text-[10px] font-medium uppercase',
						isHighlighted
							? 'border-accent-foreground/20 text-accent-foreground/75'
							: 'border-border text-muted-foreground',
					)}>{roleLabel(firstTranscriptSnippet.role)}</span
				>
				<span class="min-w-0 truncate">{firstTranscriptSnippet.text}</span>
			</div>
		{/if}
	{:else}
		<div class="flex h-full min-w-0 flex-col justify-center gap-1.5">
			<div class="flex min-w-0 items-center gap-2">
				{@render runStatusIcon(result.run.status)}
				<span class="min-w-0 truncate text-sm font-medium" title={result.run.name}>
					{result.run.name}
				</span>
				{#if result.run.isArchived || result.run.isPinned}
					<SidebarChatStateBadge isPinned={result.run.isPinned} />
				{/if}
				{#if runTimestamp}
					<span
						class="ml-auto shrink-0 whitespace-nowrap pl-1.5 text-[11px] leading-4 tabular-nums text-muted-foreground"
						title={runTimestamp.tooltip}
					>
						{runTimestamp.label}
					</span>
				{/if}
			</div>
			<div
				class={cn(
					'flex min-w-0 items-center gap-1.5 overflow-hidden text-xs',
					isHighlighted ? 'text-accent-foreground/80' : 'text-muted-foreground',
				)}
			>
				<span class="shrink-0" data-sidebar-workflow-status={result.run.status}>
					{runStatusLabel(result.run.status)}
				</span>
				<span aria-hidden="true">·</span>
				<span class="shrink-0" data-sidebar-workflow-origin={result.run.origin.kind}>
					{runOriginLabel(result.run.origin.kind)}
				</span>
				{#if result.run.definitionId === undefined}
					<span aria-hidden="true">·</span>
					<span class="truncate">{m.workflow_run_unsaved()}</span>
				{/if}
			</div>
			{#if result.run.projectPath.trim()}
				<div
					class={cn(
						'truncate text-xs',
						isHighlighted ? 'text-accent-foreground/75' : 'text-muted-foreground',
					)}
					title={result.run.projectPath}
				>
					{formatCompactProjectPath(result.run.projectPath)}
				</div>
			{/if}
		</div>
	{/if}
</button>
