<script lang="ts">
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp.js';
	import { formatCompactProjectPath } from '$lib/project-paths/compact-project-path';
	import ShieldQuestion from '@lucide/svelte/icons/shield-question';
	import Ban from '@lucide/svelte/icons/ban';
	import SidebarChatStateBadge from './SidebarChatStateBadge.svelte';
	import SidebarBranchBadge from './SidebarBranchBadge.svelte';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import CircleHelp from '@lucide/svelte/icons/circle-help';
	import CirclePlay from '@lucide/svelte/icons/circle-play';
	import CircleStop from '@lucide/svelte/icons/circle-stop';
	import CircleX from '@lucide/svelte/icons/circle-x';
	import CornerDownRight from '@lucide/svelte/icons/corner-down-right';
	import Gauge from '@lucide/svelte/icons/gauge';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Mail from '@lucide/svelte/icons/mail';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import * as m from '$lib/paraglide/messages.js';
	import { cn } from '$lib/utils/cn';
	import {
		DropdownMenu,
		DropdownMenuContent,
		DropdownMenuItem,
		DropdownMenuTrigger,
	} from '$lib/components/ui/dropdown-menu';
	import type { ChatItemLayout } from '$lib/layout/chat-item-layout.js';
	import type { SidebarAttemptLink, WorkflowRunStatus } from '$shared/workflow-types';
	import {
		estimateSidebarVirtualRowSize,
		sidebarChatInset,
		type SidebarVirtualWorkflowRunRow,
	} from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import { runOriginLabel, runStatusLabel } from '../workflows/workflow-labels.js';
	import {
		sidebarWorkflowAttentionBadges,
		type SidebarWorkflowAttentionBadge,
		type SidebarWorkflowAttentionBadgeKey,
	} from './sidebar-workflow-item.js';

	interface SidebarWorkflowRunItemProps {
		row: SidebarVirtualWorkflowRunRow;
		controls: SidebarWorkflowControls;
		layout: ChatItemLayout;
		isMobile: boolean;
		listWidth: number;
		currentTime?: Date;
		showProjectPath?: boolean;
	}

	let {
		row,
		controls,
		layout,
		isMobile,
		listWidth,
		currentTime,
		showProjectPath = false,
	}: SidebarWorkflowRunItemProps = $props();

	const INLINE_JUMP_LINK_LIMIT = 2;
	const MIN_INLINE_LINKS_WIDTH = 256;
	const contentInset = $derived(sidebarChatInset(row, layout));
	const estimatedHeight = $derived(estimateSidebarVirtualRowSize(row, layout, false, 1));
	const showsRunMeta = $derived(layout !== 'single-line' && estimatedHeight >= 44);
	const jumpChatIds = $derived(row.jumpChatIds);
	const ownedLinks = $derived(
		row.run.links.filter(
			(link) => row.containsChat(link.chatId) && !row.jumpChatIds.includes(link.chatId),
		),
	);
	const ownedLinkLabels = $derived(
		ownedLinks.map((link) => ({
			chatId: link.chatId,
			label: m.sidebar_workflow_item_owned_chat_detail({
				name: jumpChatName(link.chatId),
				detail: linkDetailLabel(link),
			}),
		})),
	);
	const collapseJumpLinks = $derived(
		isMobile || (jumpChatIds.length > 1 && listWidth - contentInset < MIN_INLINE_LINKS_WIDTH),
	);
	const inlineJumpChatIds = $derived(
		collapseJumpLinks ? [] : jumpChatIds.slice(0, INLINE_JUMP_LINK_LIMIT),
	);
	const menuChatIds = $derived(
		isMobile
			? [...new Set([...jumpChatIds, ...ownedLinks.map((link) => link.chatId)])]
			: jumpChatIds.slice(inlineJumpChatIds.length),
	);
	const showLinkStrip = $derived(jumpChatIds.length > 0);
	const linkMenuLabel = $derived(
		collapseJumpLinks
			? `${m.sidebar_workflow_item_linked_chats()} (${menuChatIds.length})`
			: `${m.sidebar_workflow_item_linked_chats()} (+${menuChatIds.length})`,
	);
	const runControlTitle = $derived.by(() => {
		return [row.run.name, ...ownedLinkLabels.map((item) => item.label)].join(' · ');
	});
	let jumpMenuOpen = $state(false);
	let jumpMenuTrigger = $state<HTMLButtonElement | null>(null);

	function handleBranchKeydown(event: KeyboardEvent): void {
		if (!row.collapsible || event.key !== (row.isCollapsed ? 'ArrowRight' : 'ArrowLeft')) return;
		event.preventDefault();
		controls.toggle(row.key);
	}

	function attentionLabel(key: SidebarWorkflowAttentionBadgeKey, count: number): string {
		switch (key) {
			case 'approvals':
				return m.sidebar_workflow_item_attention_approvals({ count });
			case 'awaitingDecision':
				return m.sidebar_workflow_item_attention_awaiting_decision({ count });
			case 'failed':
				return m.sidebar_workflow_item_attention_failed({ count });
			case 'unknown':
				return m.sidebar_workflow_item_attention_unknown({ count });
			case 'budgetLimited':
				return m.sidebar_workflow_item_attention_budget_limited({ count });
			case 'running':
				return m.sidebar_workflow_item_attention_running({ count });
			case 'processing':
				return m.sidebar_workflow_item_child_processing({ count });
			case 'unread':
				return m.sidebar_workflow_item_child_unread({ count });
		}
	}

	function attentionToneClass(key: SidebarWorkflowAttentionBadgeKey, selected: boolean): string {
		const emphasis = key === 'unread' ? 'font-bold' : '';
		if (selected) return cn(emphasis, 'text-sidebar-chat-item-selected-foreground/85');
		switch (key) {
			case 'approvals':
			case 'awaitingDecision':
			case 'unknown':
			case 'budgetLimited':
				return cn(emphasis, 'text-status-warning-muted-foreground');
			case 'failed':
				return cn(emphasis, 'text-status-error-foreground');
			case 'running':
			case 'processing':
				return cn(emphasis, 'text-status-processing-foreground');
			case 'unread':
				return cn(emphasis, 'text-foreground');
		}
	}

	function jumpChatName(chatId: string): string {
		const title = controls.chatTitle(chatId).trim();
		return title || chatId;
	}

	function linkDetailLabel(link: {
		readonly operationId: string;
		readonly attempt: number;
		readonly attemptCount: number;
	}): string {
		return m.sidebar_workflow_item_link_detail({
			operationId: link.operationId,
			attempt: link.attempt,
			count: link.attemptCount,
		});
	}

	function jumpChatLabel(chatId: string, link: SidebarAttemptLink | undefined): string {
		const name = jumpChatName(chatId);
		if (link) {
			return m.sidebar_workflow_item_open_chat_detail({
				name,
				detail: linkDetailLabel(link),
			});
		}
		return m.sidebar_workflow_item_open_chat({ name });
	}
	let retainMenuContent = $state(false);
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

{#snippet attentionIcon(key: SidebarWorkflowAttentionBadgeKey)}
	{#if key === 'approvals'}
		<ShieldQuestion class="size-3" aria-hidden="true" />
	{:else if key === 'awaitingDecision'}
		<CircleAlert class="size-3" aria-hidden="true" />
	{:else if key === 'failed'}
		<CircleX class="size-3" aria-hidden="true" />
	{:else if key === 'unknown'}
		<CircleHelp class="size-3" aria-hidden="true" />
	{:else if key === 'budgetLimited'}
		<Gauge class="size-3" aria-hidden="true" />
	{:else if key === 'running'}
		<LoaderCircle class="size-3" aria-hidden="true" />
	{:else if key === 'processing'}
		<CirclePlay class="size-3" aria-hidden="true" />
	{:else}
		<Mail class="size-3" aria-hidden="true" />
	{/if}
{/snippet}

{#snippet attentionBadges(badges: SidebarWorkflowAttentionBadge[], selected: boolean)}
	{#each badges as badge (badge.key)}
		{@const label = attentionLabel(badge.key, badge.count)}
		<span
			class={cn(
				'inline-flex shrink-0 items-center gap-0.5 rounded px-0.5 text-[10px] leading-4 tabular-nums',
				attentionToneClass(badge.key, selected),
			)}
			title={label}
			data-sidebar-workflow-attention={badge.key}
		>
			<span class="sr-only">{label}</span>
			{@render attentionIcon(badge.key)}
			<span aria-hidden="true">{badge.count}</span>
		</span>
	{/each}
{/snippet}

{#snippet runItem()}
	{@const run = row.run}
	{@const stamp =
		currentTime && run.status !== 'running'
			? formatRelativeTimestamp(run.updatedAt, currentTime)
			: null}
	{@const badges = sidebarWorkflowAttentionBadges(run.attention, {
		approvals: 'run' in row.sortable.chat ? row.sortable.chat.approvals : 0,
		processing: row.sortable.branch ? 0 : row.processing,
		unread: row.sortable.branch ? 0 : row.unread,
	})}
	{@const statusLabel = runStatusLabel(run.status)}
	{@const originLabel = runOriginLabel(run.origin.kind)}
	<div
		class={cn(
			isMobile
				? 'grid-cols-[minmax(0,1fr)_auto_max-content]'
				: 'grid-cols-[minmax(0,1fr)_auto_minmax(2rem,max-content)]',
			'relative grid h-full min-h-0 w-full items-stretch overflow-hidden bg-sidebar-chat-item-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
			row.selected && 'bg-sidebar-chat-item-selected-bg text-sidebar-chat-item-selected-foreground',
		)}
		data-typography-chat-list
		data-sidebar-workflow-key={row.key}
		data-sidebar-workflow-row="workflow-run"
		data-sidebar-workflow-selected={row.selected ? 'true' : undefined}
		data-sidebar-workflow-stale={controls.stale ? 'true' : undefined}
		data-sidebar-workflow-unresolved={run.hasUnresolvedAttempts ? 'true' : 'false'}
		data-sidebar-row-depth={row.depth}
		tabindex="-1"
	>
		<button
			type="button"
			class={cn(
				'col-span-full row-start-1 grid h-full min-w-0 grid-cols-subgrid content-center gap-y-0.5 overflow-hidden rounded-none bg-transparent pr-2 text-left transition-colors hover:bg-sidebar-chat-item-hover-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
				layout === 'single-line' ? 'py-[2px]' : 'py-[5px]',
				row.selected && 'hover:bg-sidebar-chat-item-selected-bg',
			)}
			style={`padding-left:${contentInset}px;`}
			data-sidebar-workflow-run={run.runId}
			aria-expanded={row.collapsible ? !row.isCollapsed : undefined}
			onkeydown={handleBranchKeydown}
			aria-current={row.selected ? 'page' : undefined}
			title={runControlTitle}
			onclick={() => controls.openRun(run.runId)}
		>
			<span
				class="col-span-full grid min-w-0 grid-cols-subgrid items-center text-[14px] leading-[1.3]"
				data-slot="sidebar-workflow-run-title"
			>
				<span
					class={cn(
						'flex min-w-0 items-center gap-1.5 overflow-hidden',
						row.sortable.chat.isUnread && !row.selected ? 'font-bold' : 'font-normal',
						row.selected ? 'text-sidebar-chat-item-selected-foreground' : 'text-foreground',
					)}
					title={run.name}
				>
					<span class="min-w-[min(25%,4rem)] truncate">{run.name}</span>
					{@render runStatusIcon(run.status)}
					{#if run.isArchived || run.isPinned}<SidebarChatStateBadge isPinned={run.isPinned} />{/if}
					<SidebarBranchBadge branch={row.sortable.branch} contextOnly={row.sortable.contextOnly} />
					{#if !showsRunMeta}
						<span class="sr-only">{statusLabel}</span>
						<span class="sr-only">{originLabel}</span>
						{#if run.definitionId === undefined}
							<span class="sr-only">{m.workflow_run_draft_test()}</span>
						{/if}
					{/if}
					{@render attentionBadges(badges, row.selected)}
				</span>
				{#if stamp}<span
						class={cn(
							'col-start-3 justify-self-end whitespace-nowrap pl-1.5 text-[11px] leading-4 tabular-nums',
							row.selected
								? 'text-sidebar-chat-item-selected-foreground/75'
								: 'text-muted-foreground',
							!isMobile &&
								'mr-6 transition-opacity [@media(hover:hover)_and_(pointer:fine)]:mr-0 [@media(hover:hover)_and_(pointer:fine)]:group-hover:pointer-events-none [@media(hover:hover)_and_(pointer:fine)]:group-hover:opacity-0 [@media(hover:hover)_and_(pointer:fine)]:group-focus-within:opacity-0',
						)}
						data-slot="sidebar-chat-timestamp-badge"
						title={stamp.tooltip}>{stamp.label}</span
					>{/if}
			</span>
			{#if showProjectPath && run.projectPath.trim()}
				<span
					class={cn(
						'col-start-1 max-w-full truncate text-xs font-semibold opacity-75',
						!showLinkStrip && 'col-span-full',
					)}
					title={run.projectPath}
					data-slot="chat-project-path">{formatCompactProjectPath(run.projectPath)}</span
				>
			{/if}
			{#if showsRunMeta}
				<span
					class={cn(
						'col-start-1 flex min-w-0 items-center gap-1.5 overflow-hidden text-[11px] leading-4',
						!showLinkStrip && 'col-span-full',
						row.selected
							? 'text-sidebar-chat-item-selected-foreground/80'
							: 'text-muted-foreground',
					)}
					data-slot="sidebar-workflow-run-meta"
				>
					<span class="shrink-0 truncate" data-sidebar-workflow-status={run.status}
						>{statusLabel}</span
					>
					<span aria-hidden="true">·</span>
					<span class="shrink-0 truncate" data-sidebar-workflow-origin={run.origin.kind}
						>{originLabel}</span
					>
					{#if run.definitionId === undefined}
						<span class="shrink-0 truncate" data-sidebar-workflow-draft-test
							>{m.workflow_run_draft_test()}</span
						>
					{/if}
					{#if run.linksTruncated}
						<span class="shrink-0 truncate" data-sidebar-workflow-links-truncated
							>{m.sidebar_workflow_item_more_steps()}</span
						>
					{/if}
					{#if controls.stale}
						<span class="shrink-0 truncate text-status-warning" data-sidebar-workflow-stale-label
							>{m.sidebar_workflow_item_stale()}</span
						>
					{/if}
				</span>
			{:else}
				{#if run.linksTruncated}
					<span class="sr-only">{m.sidebar_workflow_item_more_steps()}</span>
				{/if}
				{#if controls.stale}
					<span
						class="col-start-1 inline-flex shrink-0 items-center text-status-warning"
						title={m.sidebar_workflow_item_stale()}
						data-sidebar-workflow-stale-label
					>
						<span class="sr-only">{m.sidebar_workflow_item_stale()}</span>
						<TriangleAlert class="size-3" aria-hidden="true" />
					</span>
				{/if}
			{/if}
			{#each ownedLinkLabels as item (item.chatId)}
				<span class="sr-only" data-sidebar-workflow-owned-link={item.chatId}>{item.label}</span>
			{/each}
		</button>
		{#if showLinkStrip}
			<div
				class="relative col-start-2 row-start-1 flex items-center gap-0.5 pl-1"
				role="group"
				aria-label={m.sidebar_workflow_item_linked_chats()}
				data-sidebar-workflow-jump-links
			>
				{#each inlineJumpChatIds as chatId (chatId)}
					{@const link = run.links.find((candidate) => candidate.chatId === chatId)}
					{@const label = jumpChatLabel(chatId, link)}
					<button
						type="button"
						class={cn(
							'flex h-6 w-6 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-sidebar-chat-item-hover-bg hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
							row.selected && 'text-sidebar-chat-item-selected-foreground/80',
						)}
						aria-label={label}
						title={label}
						data-sidebar-workflow-jump-chat={chatId}
						onclick={() => controls.openChat(chatId)}
					>
						<CornerDownRight class="size-3.5" aria-hidden="true" />
					</button>
				{/each}
				{#if menuChatIds.length > 0}
					<DropdownMenu
						bind:open={jumpMenuOpen}
						onOpenChange={(open) => {
							if (open) retainMenuContent = true;
						}}
						onOpenChangeComplete={(open) => {
							if (!open && !jumpMenuOpen) retainMenuContent = false;
						}}
					>
						<DropdownMenuTrigger
							bind:ref={jumpMenuTrigger}
							class={cn(
								'flex shrink-0 items-center justify-center gap-0.5 rounded px-1 text-muted-foreground transition-colors hover:bg-sidebar-chat-item-hover-bg hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
								isMobile ? 'h-9 min-w-9' : 'h-6 min-w-6',
								row.selected && 'text-sidebar-chat-item-selected-foreground/80',
							)}
							aria-label={linkMenuLabel}
							title={linkMenuLabel}
							data-sidebar-workflow-jump-overflow
						>
							<CornerDownRight class="size-3.5" aria-hidden="true" />
							<span class="text-[10px] leading-4 tabular-nums" aria-hidden="true">
								{#if collapseJumpLinks}{menuChatIds.length}{:else}+{menuChatIds.length}{/if}
							</span>
						</DropdownMenuTrigger>
						{#if isMobile || jumpMenuOpen || retainMenuContent}
							<DropdownMenuContent
								align="end"
								class="max-h-80 max-w-[min(20rem,calc(100vw-1rem))]"
								aria-label={m.sidebar_workflow_item_linked_chats()}
								getFocusReturnTarget={() => jumpMenuTrigger}
							>
								{#each menuChatIds as chatId (chatId)}
									{@const link = run.links.find((candidate) => candidate.chatId === chatId)}
									{@const label = jumpChatLabel(chatId, link)}
									<DropdownMenuItem
										class={cn('min-w-0', isMobile && 'min-h-11 text-base')}
										aria-label={label}
										title={label}
										data-sidebar-workflow-jump-chat={chatId}
										onclick={() => controls.openChat(chatId)}
									>
										<CornerDownRight class="size-3.5" aria-hidden="true" />
										<span class="flex min-w-0 flex-1 flex-col">
											<span class="min-w-0 truncate">{jumpChatName(chatId)}</span>
											{#if link}
												<span
													class={cn(
														'min-w-0 text-[10px] leading-4 text-muted-foreground',
														isMobile ? 'whitespace-normal break-all' : 'truncate',
													)}>{linkDetailLabel(link)}</span
												>
											{/if}
										</span>
									</DropdownMenuItem>
								{/each}
							</DropdownMenuContent>
						{/if}
					</DropdownMenu>
				{/if}
			</div>
		{/if}
	</div>
{/snippet}
{@render runItem()}
