<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { ChatMaxWidth } from '$lib/stores/local-settings.svelte.js';
	import type { LoadingStatus as ChatLoadingStatus } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import Network from '@lucide/svelte/icons/network';
	import GitCommitHorizontal from '@lucide/svelte/icons/git-commit-horizontal';
	import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '$lib/components/ui/dropdown-menu';
	import { OverflowMenuState } from '$lib/components/shared/overflow-menu-state.svelte';
	import { attachProcessingPulse } from '$lib/chat/sessions/processing-pulse';
	import { fitComposerStatusBar } from '$lib/chat/composer/composer-status-bar-layout';
	import { retainComposerToolbarFocus } from './composer-toolbar-focus';
	import Square from '@lucide/svelte/icons/square';
	import LoadingStatus from '../LoadingStatus.svelte';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import GitSummaryButton from '$lib/components/git/GitSummaryButton.svelte';
	import GitBranchSelector from '$lib/components/git/GitBranchSelector.svelte';
	import type { GitQuickSummaryReady } from '$lib/api/git.js';
	import type { ComposerStatusBarBranchControls } from './composer-status-bar-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import ComposerStatusBarFrame from './ComposerStatusBarFrame.svelte';
	import type { ComposerStatusBarPresentation } from '$lib/chat/composer/composer-status-bar.js';
	import { cn } from '$lib/utils/cn';
	import { splitProjectPath } from '$lib/project-paths/compact-project-path';

	interface Props {
		chatMaxWidth: ChatMaxWidth;
		processing?: {
			isVisible: boolean;
			status: ChatLoadingStatus | null;
			spinnerSelectionKey?: string;
			onAbort: () => void;
		};
		reduceMotion?: boolean;
		ownsComposer?: boolean;
		loadingMessages?: boolean;
		identity?: string;
		taskCount?: number | null;
		scheduledTasks?: Snippet<[compact: boolean]>;
		agentCounts?: { total: number; running: number };
		agents?: Snippet<[compact: boolean, folded: boolean, anchor: HTMLElement | null]>;
		onAgents?: () => void;
		items: ComposerStatusBarPresentation;
		projectPath: string;
		onProjectPath?: () => void;
		summary: GitQuickSummaryReady | null;
		isRefreshing: boolean;
		isMobile?: boolean;
		lastError?: string | null;
		branchSelector?: ComposerStatusBarBranchControls | null;
		onCommit: () => void;
		announcementsEnabled?: boolean;
	}

	let {
		chatMaxWidth,
		processing,
		reduceMotion = false,
		ownsComposer = true,
		loadingMessages = false,
		identity,
		taskCount = null,
		scheduledTasks,
		agentCounts,
		agents,
		onAgents,
		items,
		projectPath,
		onProjectPath,
		summary,
		isRefreshing,
		isMobile = false,
		lastError = null,
		branchSelector = null,
		onCommit,
		announcementsEnabled = true,
	}: Props = $props();
	const pathParts = $derived(splitProjectPath(projectPath));
	const pathSeparator = $derived(
		pathParts.parent && !/[\\/]$/.test(pathParts.parent)
			? projectPath[pathParts.parent.length]
			: '',
	);
	const projectPathLabel = $derived(`${m.sidebar_project_path_menu_item()}: ${projectPath}`);
	const targetButtonClass =
		'inline-flex h-[32px] items-center gap-1.5 rounded-md border border-border bg-background/65 px-2 py-1 text-xs text-muted-foreground hover:bg-muted transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring';

	const loading = $derived.by(() => {
		if (loadingMessages) return { kind: 'messages', label: m.chat_chat_loading_chat_messages() };
		if (items.discoverGit && isRefreshing && !lastError) {
			return { kind: 'git', label: m.git_quick_status_loading() };
		}
		return null;
	});
	const gitBusy = $derived((items.gitBranch || items.commit) && isRefreshing);
	const showCommit = $derived(items.commit && (!processing || processing.isVisible));
	const stop = $derived(
		processing?.isVisible && processing.status?.can_interrupt !== false
			? processing.onAbort
			: undefined,
	);
	let row = $state<HTMLDivElement>();
	let width = $state(0);
	let remSize = $state.raw<DOMRectReadOnly>();
	const rem = $derived(remSize?.width || 16);
	let stopWidth = $state(0);
	let commitWidth = $state(0);
	let agentsWidth = $state(0);
	let tasksWidth = $state(0);
	let anchor = $state<HTMLButtonElement | null>(null);
	const menu = new OverflowMenuState();
	const visible = $derived({
		path: !processing && items.projectPath,
		branch: !processing && items.gitBranch && !!summary,
		tasks: taskCount !== null,
		agents: !!agentCounts?.total,
		commit: showCommit,
		stop: !!stop,
	});
	const layout = $derived(fitComposerStatusBar({
		width, rem, visible, processing: !!processing?.isVisible, loading: !!loading,
		fullWidths: {
			tasks: taskCount && tasksWidth ? tasksWidth + 2 * rem + 3 : 0,
			agents: agentCounts?.running && agentsWidth ? agentsWidth + 2 * rem + 3 : 0,
			stop: stopWidth && stopWidth + 2.375 * rem + 3,
			commit: commitWidth && commitWidth + 1.25 * rem + 3,
		},
	}));
	const { full, folded } = $derived(layout);
	const inlinePath = $derived(visible.path && !folded.has('path'));
	const inlineBranch = $derived(visible.branch && !folded.has('branch'));
	const hiddenActivity = $derived(folded.has('agents') && !!agentCounts?.running);
	const overflowLabel = $derived(hiddenActivity && agentCounts
		? m.chat_tray_more_actions() + ' · ' + m.chat_agents_counts({ active: agentCounts.running, total: agentCounts.total })
		: m.chat_tray_more_actions());

	let generation = 0;
	export function close() {
		generation++;
		menu.setOpen(false);
	}
	$effect.pre(() => {
		void identity;
		void isMobile;
		close();
	});
	$effect.pre(() => {
		if (!visible.commit || folded.has('commit')) commitWidth = 0;
		if (!stop) stopWidth = 0;
		const ids = [...folded];
		if (row) void retainComposerToolbarFocus(row, () => ids, (_, afterClose) => menu.closeThen(afterClose));
		if (!ids.length) menu.setOpen(false);
	});

	function select(id: 'path' | 'branch' | 'agents' | 'commit') {
		const token = generation;
		const source = identity;
		menu.closeThen(() => {
			if (token !== generation || source !== identity || !row?.isConnected || !visible[id]) return;
			if (id === 'path') onProjectPath?.();
			if (id === 'branch') branchSelector?.onToggle();
			if (id === 'agents') onAgents?.();
			if (id === 'commit') onCommit();
		});
	}
</script>

<ComposerStatusBarFrame
	bind:row
	onMeasure={(rect) => width = rect.width}
	{chatMaxWidth}
	{ownsComposer}
	{reduceMotion}
	processing={Boolean(processing)}
	{announcementsEnabled}
	busy={loading !== null || gitBusy}
>
	<div aria-hidden="true" inert class="invisible absolute h-0 w-0 overflow-hidden whitespace-nowrap text-xs tabular-nums">
		<span class="block w-4" bind:contentRect={remSize}></span>
		<span class="block w-max" bind:offsetWidth={tasksWidth}>{taskCount || ''}</span>
		<span class="block w-max" bind:offsetWidth={agentsWidth}>{agentCounts?.running || ''}</span>
	</div>
	{#if loading}
		<span class={layout.hideLoader ? 'sr-only' : 'shrink-0 text-muted-foreground'} data-tray-loading={loading.kind}>
			<LoaderCircle
				class={cn('size-4', !reduceMotion && 'motion-safe:animate-spin')}
				aria-hidden="true"
			/>
			<span class="sr-only">{loading.label}</span>
		</span>
	{/if}
	{#if processing}
		<LoadingStatus
			isVisible={processing.isVisible}
			status={processing.status}
			spinnerSelectionKey={processing.spinnerSelectionKey}
			{reduceMotion}
		/>
	{:else if visible.path || visible.branch}
		<div
			hidden={!inlinePath && !inlineBranch}
			class="@container/composer-targets grid min-w-0 flex-1 grid-flow-col auto-cols-[minmax(0,max-content)] items-center justify-start gap-[8px] text-xs"
		>
			{#if inlinePath}
				<button
					type="button"
					class={cn(
						targetButtonClass,
						'w-[32px] min-w-0 justify-center disabled:cursor-not-allowed disabled:opacity-50',
						inlineBranch
							? '@[18rem]/composer-targets:w-auto'
							: '@[10rem]/composer-targets:w-auto',
					)}
					onclick={onProjectPath}
					disabled={!onProjectPath}
					aria-label={projectPathLabel}
					aria-haspopup="dialog"
					title={projectPathLabel}
					data-composer-project-path
					data-composer-control="path"
				>
					<FolderOpen class="h-3.5 w-3.5 shrink-0" />
					<span
						class={cn(
							'hidden min-w-0 font-medium text-foreground',
							inlineBranch ? '@[18rem]/composer-targets:flex' : '@[10rem]/composer-targets:flex',
						)}
						aria-hidden="true"
						data-composer-project-path-label
					>
						<span class="min-w-0 shrink-[9999] overflow-hidden text-ellipsis whitespace-pre"
							>{pathParts.parent}</span
						>
						<span class="min-w-0 overflow-hidden text-ellipsis whitespace-pre"
							>{pathSeparator}{pathParts.name}</span
						>
					</span>
					<ChevronDown
						class={cn(
							'hidden h-3.5 w-3.5 shrink-0',
							inlineBranch
								? '@[18rem]/composer-targets:block'
								: '@[10rem]/composer-targets:block',
						)}
					/>
				</button>
			{/if}
			{#if items.gitBranch && summary}
				{#if branchSelector}
					<GitBranchSelector
						{...branchSelector}
						folded={folded.has('branch')}
						overflowAnchor={folded.has('branch') ? anchor : null}
						currentBranch={summary.branch || 'HEAD'}
						{isMobile}
						side="top"
						menuClass="w-[min(36rem,calc(100vw-2rem))]"
						triggerClass={cn(targetButtonClass, 'w-[32px] justify-center @[12rem]/composer-targets:w-auto min-w-0 max-w-44 sm:max-w-80')}
						iconClass="h-3.5 w-3.5 shrink-0"
						labelClass="hidden @[12rem]/composer-targets:block max-w-32 text-xs font-medium text-foreground"
						chevronClass="hidden @[12rem]/composer-targets:block h-3.5 w-3.5 shrink-0"
					/>
				{:else if inlineBranch}
					<span
						data-slot="chat-git-branch"
						class="inline-flex h-[32px] w-[32px] min-w-0 items-center justify-center gap-1.5 rounded-md border border-border bg-background/65 px-2 py-1 text-muted-foreground @[12rem]/composer-targets:w-auto"
						title={summary.branch}
					>
						<GitBranch class="h-3.5 w-3.5 shrink-0" />
						<span class="sr-only max-w-32 truncate font-medium text-foreground @[12rem]/composer-targets:not-sr-only"
							>{summary.branch || 'HEAD'}</span
						>
					</span>
				{/if}
			{/if}
		</div>
	{/if}
	<div class="ml-auto flex shrink-0 items-center gap-[8px] empty:hidden">
		{@render scheduledTasks?.(!full.has('tasks'))}
		{@render agents?.(!full.has('agents'), folded.has('agents'), folded.has('agents') ? anchor : null)}
		{#if showCommit && !folded.has('commit')}
			<GitSummaryButton {summary} {isRefreshing} {lastError} {onCommit}
				compact={!full.has('commit')} bind:labelWidth={commitWidth} />
		{/if}
		{#if folded.size}
			<DropdownMenu open={menu.open} onOpenChange={menu.setOpen}>
				<DropdownMenuTrigger
					bind:ref={anchor}
					data-composer-overflow="tray"
					data-agents-active={hiddenActivity ? '' : undefined}
					{@attach hiddenActivity ? attachProcessingPulse : undefined}
					title={overflowLabel}
					aria-label={overflowLabel}
					class={cn(targetButtonClass, 'w-[32px] justify-center px-0')}
				>
					<Ellipsis class="size-4" />
				</DropdownMenuTrigger>
				<DropdownMenuContent
					align="end" side="top" sideOffset={8} collisionPadding={8}
					class="w-64 max-w-[calc(100vw-1rem)]"
					getFocusReturnTarget={() => anchor}
					onCloseAutoFocus={menu.onCloseAutoFocus}
				>
					{#if folded.has('path')}
						<DropdownMenuItem data-composer-control="path" disabled={!onProjectPath} onSelect={() => select('path')}>
							<FolderOpen /><span class="truncate" title={projectPathLabel}>{projectPathLabel}</span>
						</DropdownMenuItem>
					{/if}
					{#if folded.has('branch') && summary}
						<DropdownMenuItem data-composer-control="branch" disabled={!branchSelector} onSelect={() => select('branch')}>
							<GitBranch /><span class="truncate">{m.git_branch_selector_trigger_label({ branch: summary.branch || 'HEAD' })}</span>
						</DropdownMenuItem>
					{/if}
					{#if folded.has('agents') && agentCounts}
						<DropdownMenuItem data-composer-control="agents" onSelect={() => select('agents')}>
							<Network />{m.chat_subagent_management_label()} · {m.chat_agents_counts({ active: agentCounts.running, total: agentCounts.total })}
						</DropdownMenuItem>
					{/if}
					{#if folded.has('commit')}
						<DropdownMenuItem data-composer-control="commit" onSelect={() => select('commit')}>
							<GitCommitHorizontal />{m.git_changes_commit()}
							{#if summary?.diffStats}
								{m.git_quick_status_additions({ count: summary.diffStats.additions })}
								{m.git_quick_status_deletions({ count: summary.diffStats.deletions })}
							{/if}
							{#if lastError}<span class="truncate" title={lastError}>{lastError}</span>{/if}
						</DropdownMenuItem>
					{/if}
				</DropdownMenuContent>
			</DropdownMenu>
		{/if}
		{#if stop}
			<button
				type="button"
				onclick={stop}
				aria-label={m.chat_loading_stop()}
				title={m.chat_loading_stop()}
				class="inline-flex h-[32px] {full.has('stop') ? 'px-2.5' : 'w-[32px]'} flex-shrink-0 items-center justify-center gap-1.5 rounded-md border border-border bg-background/70 text-xs font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
			>
				<Square class="size-3" aria-hidden="true" />
				<span class={full.has('stop') ? 'flex' : 'sr-only'}>
					<span class="w-max inline-block" bind:offsetWidth={stopWidth}>{m.chat_loading_stop()}</span>
				</span>
			</button>
		{/if}
	</div>
</ComposerStatusBarFrame>
