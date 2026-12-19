<script lang="ts">
	import Ban from '@lucide/svelte/icons/ban';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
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
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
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
		sidebarTreeInset,
		type SidebarVirtualWorkflowRow,
	} from '$lib/sidebar/display/sidebar-virtual-chat-list';
	import type { SidebarWorkflowControls } from '$lib/sidebar/display/sidebar-workflow-controls';
	import { runOriginLabel, runStatusLabel } from '../workflows/workflow-labels.js';
	import {
		sidebarWorkflowAttentionBadges,
		sidebarWorkflowChildAttentionBadges,
		type SidebarWorkflowAttentionBadge,
		type SidebarWorkflowAttentionBadgeKey,
	} from './sidebar-workflow-item.js';

	interface SidebarWorkflowRunItemProps {
		row: SidebarVirtualWorkflowRow;
		controls: SidebarWorkflowControls;
		layout: ChatItemLayout;
		isMobile: boolean;
	}

	let { row, controls, layout, isMobile }: SidebarWorkflowRunItemProps = $props();

	const INLINE_JUMP_LINK_LIMIT = 2;
	const contentInset = $derived(sidebarTreeInset(row));
	const estimatedHeight = $derived(estimateSidebarVirtualRowSize(row, layout, false, 1));
	const showsRunMeta = $derived(
		row.type === 'workflow-run' && layout !== 'single-line' && estimatedHeight >= 44,
	);
	const disclosureWidthClass = $derived(isMobile ? 'w-9' : 'w-6');
	const jumpChatIds = $derived(row.type === 'workflow-run' ? row.jumpChatIds : []);
	const ownedLinks = $derived(
		row.type === 'workflow-run'
			? row.run.links.filter(
					(link) => row.containsChat(link.chatId) && !row.jumpChatIds.includes(link.chatId),
				)
			: [],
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
	const inlineJumpChatIds = $derived(
		isMobile ? [] : jumpChatIds.slice(0, INLINE_JUMP_LINK_LIMIT),
	);
	const menuChatIds = $derived(
		isMobile
			? [...new Set([...jumpChatIds, ...ownedLinks.map((link) => link.chatId)])]
			: jumpChatIds.slice(INLINE_JUMP_LINK_LIMIT),
	);
	const showLinkStrip = $derived(inlineJumpChatIds.length > 0 || menuChatIds.length > 0);
	const linkMenuLabel = $derived(
		isMobile
			? `${m.sidebar_workflow_item_linked_chats()} (${menuChatIds.length})`
			: `${m.sidebar_workflow_item_linked_chats()} (+${menuChatIds.length})`,
	);
	const runControlTitle = $derived.by(() => {
		if (row.type !== 'workflow-run') return undefined;
		return [row.run.name, ...ownedLinkLabels.map((item) => item.label)].join(' · ');
	});
	let jumpMenuOpen = $state(false);
	let jumpMenuTrigger = $state<HTMLButtonElement | null>(null);

	function toggleDisclosure(key: string, disabled: boolean): void {
		if (disabled) return;
		controls.toggle(key);
	}

	function handleDisclosureKeydown(
		event: KeyboardEvent,
		collapsed: boolean,
		key: string,
		disabled: boolean,
	): void {
		if (disabled) return;
		if (event.key === 'ArrowRight' && collapsed) {
			event.preventDefault();
			controls.toggle(key);
		} else if (event.key === 'ArrowLeft' && !collapsed) {
			event.preventDefault();
			controls.toggle(key);
		}
	}

	function attentionLabel(key: SidebarWorkflowAttentionBadgeKey, count: number): string {
		switch (key) {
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
	{#if key === 'awaitingDecision'}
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

{#if row.type === 'workflow-run'}
	{@const run = row.run}
	{@const badges = sidebarWorkflowAttentionBadges(run.attention, {
		processing: row.processing,
		unread: row.unread,
	})}
	{@const statusLabel = runStatusLabel(run.status)}
	{@const originLabel = runOriginLabel(run.origin.kind)}
	<div
		class={cn(
			'group relative flex h-full min-h-0 w-full items-stretch overflow-hidden bg-sidebar-chat-item-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
			row.selected && 'bg-sidebar-chat-item-selected-bg text-sidebar-chat-item-selected-foreground',
		)}
		style={`padding-left:${contentInset}px;`}
		data-sidebar-workflow-key={row.key}
		data-sidebar-workflow-row="workflow-run"
		data-sidebar-workflow-selected={row.selected ? 'true' : undefined}
		data-sidebar-workflow-stale={controls.stale ? 'true' : undefined}
		data-sidebar-workflow-unresolved={run.hasUnresolvedAttempts ? 'true' : 'false'}
		data-sidebar-row-depth={row.depth}
		tabindex="-1"
	>
		{#if row.collapsible}
			<button
				type="button"
				class={cn(
					'flex h-full shrink-0 items-center justify-center text-muted-foreground transition-colors hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-default',
					row.selected && 'text-sidebar-chat-item-selected-foreground/80',
					disclosureWidthClass,
				)}
				aria-expanded={!row.isCollapsed}
				aria-disabled={row.searchForcedOpen === true ? 'true' : undefined}
				aria-label={row.isCollapsed
					? m.sidebar_workflow_item_expand_run({ name: run.name })
					: m.sidebar_workflow_item_collapse_run({ name: run.name })}
				disabled={row.searchForcedOpen === true}
				data-sidebar-workflow-disclosure={row.key}
				onclick={() => toggleDisclosure(row.key, row.searchForcedOpen === true)}
				onkeydown={(event) =>
					handleDisclosureKeydown(
						event,
						row.isCollapsed,
						row.key,
						row.searchForcedOpen === true,
					)}
			>
				<ChevronRight
					class={cn(
						'size-3.5 shrink-0 transition-transform motion-reduce:transition-none',
						!row.isCollapsed && 'rotate-90',
					)}
					aria-hidden="true"
				/>
			</button>
		{:else}
			<span class={cn('shrink-0', disclosureWidthClass)} aria-hidden="true"></span>
		{/if}
		<button
			type="button"
			class={cn(
				'flex h-full min-w-0 flex-1 flex-col justify-center gap-0.5 rounded-none bg-transparent pr-2 text-left transition-colors hover:bg-sidebar-chat-item-hover-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
				isMobile && 'py-1',
				row.selected && 'hover:bg-sidebar-chat-item-selected-bg',
			)}
			data-sidebar-workflow-run={run.runId}
			aria-current={row.selected ? 'page' : undefined}
			title={runControlTitle}
			onclick={() => controls.openRun(run.runId)}
		>
			<span class="flex min-w-0 items-center gap-1.5" data-slot="sidebar-workflow-run-title">
				{@render runStatusIcon(run.status)}
				<span
					class={cn(
						'min-w-0 truncate text-[13px] font-medium',
						row.selected ? 'text-sidebar-chat-item-selected-foreground' : 'text-foreground',
					)}
					title={run.name}
				>
					{run.name}
				</span>
				{#if !showsRunMeta}
					<span class="sr-only">{statusLabel}</span>
					<span class="sr-only">{originLabel}</span>
					{#if run.definitionId === undefined}
						<span class="sr-only">{m.workflow_run_draft_test()}</span>
					{/if}
				{/if}
				{@render attentionBadges(badges, row.selected)}
			</span>
			{#if showsRunMeta}
				<span
					class={cn(
						'flex min-w-0 items-center gap-1.5 overflow-hidden text-[11px] leading-4',
						row.selected
							? 'text-sidebar-chat-item-selected-foreground/80'
							: 'text-muted-foreground',
					)}
					data-slot="sidebar-workflow-run-meta"
				>
					<span class="shrink-0 truncate" data-sidebar-workflow-status={run.status}>{statusLabel}</span>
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
						class="inline-flex shrink-0 items-center text-status-warning"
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
				class="flex max-w-[45%] shrink-0 items-center gap-0.5 overflow-hidden pr-2"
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
					<DropdownMenu bind:open={jumpMenuOpen}>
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
								{#if isMobile}{menuChatIds.length}{:else}+{menuChatIds.length}{/if}
							</span>
						</DropdownMenuTrigger>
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
												)}
												>{linkDetailLabel(link)}</span
											>
										{/if}
									</span>
								</DropdownMenuItem>
							{/each}
						</DropdownMenuContent>
					</DropdownMenu>
				{/if}
			</div>
		{/if}
	</div>
{:else if row.type === 'workflow-group'}
	{@const childBadges = sidebarWorkflowChildAttentionBadges({
		processing: row.processing,
		unread: row.unread,
	})}
	{@const countLabel = m.sidebar_workflow_item_run_count({ count: row.count })}
	<div
		class={cn(
			'group relative flex h-full min-h-0 w-full items-stretch overflow-hidden bg-sidebar-chat-item-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring',
			row.selected && 'bg-sidebar-chat-item-selected-bg text-sidebar-chat-item-selected-foreground',
		)}
		style={`padding-left:${contentInset}px;`}
		data-sidebar-workflow-key={row.key}
		data-sidebar-workflow-row="workflow-group"
		data-sidebar-workflow-selected={row.selected ? 'true' : undefined}
		data-sidebar-workflow-stale={controls.stale ? 'true' : undefined}
		data-sidebar-row-depth={row.depth}
		tabindex="-1"
	>
		<button
			type="button"
			class={cn(
				'flex h-full min-w-0 flex-1 items-center gap-1.5 bg-transparent pr-2 text-left transition-colors hover:bg-sidebar-chat-item-hover-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-default',
				isMobile && 'py-1',
				row.selected && 'hover:bg-sidebar-chat-item-selected-bg',
			)}
			aria-expanded={!row.isCollapsed}
			aria-disabled={row.searchForcedOpen === true ? 'true' : undefined}
			aria-label={row.isCollapsed
				? m.sidebar_workflow_item_expand_group({ name: row.name })
				: m.sidebar_workflow_item_collapse_group({ name: row.name })}
			aria-current={row.selected ? 'true' : undefined}
			disabled={row.searchForcedOpen === true}
			data-sidebar-workflow-group={row.key}
			onclick={() => toggleDisclosure(row.key, row.searchForcedOpen === true)}
			onkeydown={(event) =>
				handleDisclosureKeydown(event, row.isCollapsed, row.key, row.searchForcedOpen === true)}
		>
			<ChevronRight
				class={cn(
					'size-3.5 shrink-0 text-muted-foreground transition-transform motion-reduce:transition-none',
					!row.isCollapsed && 'rotate-90',
				)}
				aria-hidden="true"
			/>
			<span
				class={cn(
					'min-w-0 flex-1 truncate text-[13px] font-medium',
					row.selected ? 'text-sidebar-chat-item-selected-foreground' : 'text-foreground',
				)}
				title={row.name}
			>
				{row.name}
			</span>
			{#if controls.stale}
				<span
					class="inline-flex shrink-0 items-center text-status-warning"
					title={m.sidebar_workflow_item_stale()}
					data-sidebar-workflow-stale-label
				>
					<span class="sr-only">{m.sidebar_workflow_item_stale()}</span>
					<TriangleAlert class="size-3" aria-hidden="true" />
				</span>
			{/if}
			{@render attentionBadges(childBadges, row.selected)}
			<span
				class={cn(
					'inline-flex shrink-0 items-center rounded px-1 text-[10px] leading-4 tabular-nums',
					row.selected
						? 'text-sidebar-chat-item-selected-foreground/80'
						: 'text-muted-foreground',
				)}
				title={countLabel}
				data-sidebar-workflow-group-count
			>
				<span class="sr-only">{countLabel}</span>
				<span aria-hidden="true">{row.count}</span>
			</span>
		</button>
	</div>
{:else}
	{@const bandAttention = row.isCollapsed && row.actionableCount
		? m.sidebar_workflow_item_band_attention({ count: row.actionableCount })
		: null}
	{@const countLabel = m.sidebar_workflow_item_run_count({ count: row.count })}
	<div
		class="group relative flex h-full min-h-0 w-full items-stretch overflow-hidden bg-card focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
		style={`padding-left:${contentInset}px;`}
		data-sidebar-workflow-key={row.key}
		data-sidebar-workflow-row="workflow-band"
		data-sidebar-workflow-stale={controls.stale ? 'true' : undefined}
		data-sidebar-row-depth={row.depth}
		tabindex="-1"
		aria-busy={controls.loading ? 'true' : undefined}
	>
		<button
			type="button"
			class="flex h-full min-w-0 flex-1 items-center gap-1.5 bg-transparent pr-2 text-left transition-colors hover:bg-sidebar-chat-item-hover-bg focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring disabled:cursor-default"
			aria-expanded={!row.isCollapsed}
			aria-disabled={row.searchForcedOpen === true ? 'true' : undefined}
			aria-label={row.isCollapsed
				? [m.sidebar_workflow_item_expand_band(), bandAttention].filter(Boolean).join(', ')
				: m.sidebar_workflow_item_collapse_band()}
			disabled={row.searchForcedOpen === true}
			data-sidebar-workflow-band={row.key}
			onclick={() => toggleDisclosure(row.key, row.searchForcedOpen === true)}
			onkeydown={(event) =>
				handleDisclosureKeydown(event, row.isCollapsed, row.key, row.searchForcedOpen === true)}
		>
			<ChevronRight
				class={cn(
					'size-3.5 shrink-0 text-muted-foreground transition-transform motion-reduce:transition-none',
					!row.isCollapsed && 'rotate-90',
				)}
				aria-hidden="true"
			/>
			<span
				class="shrink-0 text-[10.5px] font-semibold uppercase tracking-[0.06em] text-muted-foreground"
				data-slot="sidebar-workflow-band-label">{m.workflow_runs_title()}</span
			>
			<span
				class="inline-flex shrink-0 items-center rounded px-1 text-[10px] leading-4 tabular-nums text-muted-foreground"
				title={countLabel}
				data-sidebar-workflow-band-count
			>
				<span class="sr-only">{countLabel}</span>
				<span aria-hidden="true">{row.count}</span>
			</span>
			{#if bandAttention}
				<span
					class="inline-flex shrink-0 items-center gap-1 text-[11px] font-semibold tabular-nums text-status-warning"
					title={bandAttention}
					data-sidebar-workflow-band-attention
				>
					<CircleAlert class="size-3.5" aria-hidden="true" />
					{row.actionableCount}
				</span>
			{/if}
			{#if controls.stale}
				<span class="shrink-0 text-[10px] leading-4 text-status-warning" data-sidebar-workflow-stale-label
					>{m.sidebar_workflow_item_stale()}</span
				>
			{/if}
		</button>
		{#if controls.failed}
			<button
				type="button"
				class="flex h-full shrink-0 items-center gap-1 px-2 text-[11px] text-muted-foreground transition-colors hover:bg-sidebar-chat-item-hover-bg hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
				aria-label={m.sidebar_workflow_item_retry()}
				title={m.sidebar_workflow_item_retry()}
				data-sidebar-workflow-retry
				onclick={() => controls.retry()}
			>
				<RefreshCw class="size-3.5" aria-hidden="true" />
				<span>{m.sidebar_workflow_item_retry()}</span>
			</button>
		{/if}
		{#if controls.hasMoreTerminal}
			<button
				type="button"
				class="flex h-full shrink-0 items-center px-2 text-[11px] text-muted-foreground transition-colors hover:bg-sidebar-chat-item-hover-bg hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-inset focus-visible:ring-ring"
				data-sidebar-workflow-library-link
				onclick={() => controls.openLibrary()}
			>
				{m.sidebar_workflow_item_view_library()}
			</button>
		{/if}
	</div>
{/if}
