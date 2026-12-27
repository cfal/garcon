<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { ChatMaxWidth } from '$lib/chat/conversation/preference-definitions.js';
	import type { LoadingStatus as ChatLoadingStatus } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
	import { OverflowMenuState } from '$lib/components/shared/overflow-menu-state.svelte';
	import { fitComposerStatusBar, type FoldableTrayAction } from '$lib/chat/composer/composer-status-bar-layout';
	import { retainComposerToolbarFocus } from './composer-toolbar-focus';
	import { delayedLoading } from '../delayed-loading.svelte.js';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import Square from '@lucide/svelte/icons/square';
	import LoadingStatus from '../LoadingStatus.svelte';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import Workflow from '@lucide/svelte/icons/workflow';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import GitSummaryButton from '$lib/components/git/GitSummaryButton.svelte';
	import GitBranchSelector from '$lib/components/git/GitBranchSelector.svelte';
	import type { GitQuickSummaryReady } from '$lib/api/git.js';
	import type { ComposerStatusBarBranchControls } from './composer-status-bar-types.js';
	import * as m from '$lib/paraglide/messages.js';
	import ComposerStatusBarFrame from './ComposerStatusBarFrame.svelte';
	import ComposerStatusBarOverflow from './ComposerStatusBarOverflow.svelte';
	import {
		TRAY_ACTION_BUTTON_CLASS,
		TRAY_TARGET_BUTTON_CLASS,
		type ComposerStatusBarPresentation,
	} from '$lib/chat/composer/composer-status-bar.js';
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
		identity?: string;
		taskCount?: number | null;
		scheduledTasks?: Snippet<[compact: boolean]>;
		agentCounts?: { total: number; running: number };
		agents?: Snippet<[compact: boolean, folded: boolean, anchor: HTMLElement | null]>;
		onAgents?: () => void;
		owningRunId?: string | null;
		onOwningRun?: () => void;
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
		identity,
		taskCount = null,
		scheduledTasks,
		agentCounts,
		agents,
		onAgents,
		owningRunId = null,
		onOwningRun,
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

	const discoveringGit = $derived(items.discoverGit && isRefreshing && !lastError);
	const gitBusy = $derived((items.gitBranch || items.commit) && isRefreshing);
	const showGitRefresh = delayedLoading(() =>
		gitBusy && summary && !processing && !lastError ? identity ?? projectPath : null,
	);
	const refreshIcon = $derived(showGitRefresh() ? gitSpinner : undefined);
	const stop = $derived(
		processing?.isVisible && processing.status?.canInterrupt !== false
			? processing.onAbort
			: undefined,
	);
	let row = $state<HTMLDivElement>();
	let width = $state(0);
	let rem = $state(16);

	function measureRem({ width }: DOMRectReadOnly) {
		if (width) rem = width;
	}

	const labels = $state({ stop: 0, commit: 0, agents: 0, tasks: 0 });
	let anchor = $state<HTMLButtonElement | null>(null);
	const menu = new OverflowMenuState();
	const visible = $derived({
		path: !processing && items.projectPath,
		branch: !processing && items.gitBranch && !!summary,
		tasks: taskCount !== null,
		agents: !!agentCounts?.total,
		workflow: Boolean(owningRunId),
		commit: items.commit && (!processing || processing.isVisible),
		stop: !!stop,
	});
	const { folded, full, actionGap, hideStatus } = $derived(fitComposerStatusBar({
		width, rem, visible, processing: !!processing?.isVisible,
		labelWidths: {
			tasks: taskCount ? labels.tasks : 0,
			agents: agentCounts?.running ? labels.agents : 0,
			stop: labels.stop,
			commit: labels.commit,
		},
	}));
	const agentsFolded = $derived(folded.has('agents'));
	const inlinePath = $derived(visible.path && !folded.has('path'));
	const inlineBranch = $derived(visible.branch && !folded.has('branch'));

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
		if (!visible.commit || folded.has('commit')) labels.commit = 0;
		if (!stop) labels.stop = 0;
	});
	$effect.pre(() => {
		const ids = [...folded];
		if (row) void retainComposerToolbarFocus(row, () => ids, (_, afterClose) => menu.closeThen(afterClose));
		if (!ids.length) menu.setOpen(false);
	});

	function select(id: FoldableTrayAction) {
		const token = generation;
		const source = identity;
		menu.closeThen(() => {
			if (token !== generation || source !== identity || !row?.isConnected || !visible[id]) return;
			if (id === 'path') onProjectPath?.();
			else if (id === 'branch') branchSelector?.onToggle();
			else if (id === 'agents') onAgents?.();
			else if (id === 'workflow') onOwningRun?.();
			else if (id === 'commit') onCommit();
		});
	}
</script>

{#snippet gitSpinner(iconClass: string)}
	<LoaderCircle class={cn(iconClass, !reduceMotion && 'motion-safe:animate-spin')} aria-hidden="true" data-git-refresh />
{/snippet}

<ComposerStatusBarFrame
	bind:row
	onMeasure={(rect) => width = rect.width}
	{chatMaxWidth}
	{ownsComposer}
	{reduceMotion}
	processing={Boolean(processing)}
	{announcementsEnabled}
	busy={discoveringGit || gitBusy}
>
	<div aria-hidden="true" inert class="invisible absolute h-0 w-0 overflow-hidden whitespace-nowrap text-xs tabular-nums">
		<span class="block w-4" bind:contentRect={null, measureRem}></span>
		<span class="block w-max" bind:offsetWidth={labels.tasks}>{taskCount || ''}</span>
		<span class="block w-max" bind:offsetWidth={labels.agents}>{agentCounts?.running || ''}</span>
	</div>
	{#if discoveringGit}
		<span class="sr-only">{m.git_quick_status_loading()}</span>
	{/if}
	{#if processing}
		<LoadingStatus
			isVisible={processing.isVisible}
			visuallyHidden={hideStatus}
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
						TRAY_TARGET_BUTTON_CLASS,
						'min-w-0 disabled:cursor-not-allowed disabled:opacity-50',
						inlineBranch
							? '@[18rem]/composer-targets:w-auto @[18rem]/composer-targets:px-2'
							: '@[10rem]/composer-targets:w-auto @[10rem]/composer-targets:px-2',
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
						{refreshIcon}
						folded={!inlineBranch}
						overflowAnchor={inlineBranch ? null : anchor}
						currentBranch={summary.branch || 'HEAD'}
						{isMobile}
						side="top"
						menuClass="w-[min(36rem,calc(var(--app-width,100vw)-2rem))]"
						triggerClass={cn(TRAY_TARGET_BUTTON_CLASS, '@[12rem]/composer-targets:w-auto @[12rem]/composer-targets:px-2 min-w-0 max-w-44 sm:max-w-80')}
						iconClass="h-3.5 w-3.5 shrink-0"
						labelClass="hidden @[12rem]/composer-targets:block max-w-32 text-xs font-medium text-foreground"
						chevronClass="hidden @[12rem]/composer-targets:block h-3.5 w-3.5 shrink-0"
					/>
				{:else if inlineBranch}
					<span
						data-slot="chat-git-branch"
						class="inline-flex h-[32px] w-[32px] min-w-0 items-center justify-center gap-1.5 rounded-md border border-border bg-background/65 px-0 py-1 text-muted-foreground @[12rem]/composer-targets:w-auto @[12rem]/composer-targets:px-2"
						title={summary.branch}
					>
						{#if refreshIcon}
							{@render refreshIcon('size-3.5 shrink-0')}
						{:else}
							<GitBranch class="size-3.5 shrink-0" />
						{/if}
						<span class="absolute max-w-0 truncate font-medium text-foreground @[12rem]/composer-targets:static @[12rem]/composer-targets:max-w-32"
							>{summary.branch || 'HEAD'}</span
						>
					</span>
				{/if}
			{/if}
		</div>
	{/if}
	<div class="ml-auto flex shrink-0 items-center empty:hidden" style:gap="{actionGap}px">
		{@render scheduledTasks?.(!full.has('tasks'))}
		{@render agents?.(!full.has('agents'), agentsFolded, agentsFolded ? anchor : null)}
		{#if owningRunId && !folded.has('workflow')}
			<button
				type="button"
				onclick={onOwningRun}
				aria-label={m.chat_workflow_tray_label()}
				title={m.chat_workflow_tray_label()}
				class="{TRAY_ACTION_BUTTON_CLASS} w-[32px] shrink-0"
				data-composer-control="workflow"
				data-owning-run-trigger
				data-owning-run-id={owningRunId}
			>
				<Workflow class="size-3.5" aria-hidden="true" />
			</button>
		{/if}
		{#if visible.commit && !folded.has('commit')}
			<GitSummaryButton {summary} {isRefreshing} {refreshIcon} {lastError} {onCommit}
				compact={!full.has('commit')} bind:labelWidth={labels.commit} />
		{/if}
		<ComposerStatusBarOverflow
			bind:anchor
			{menu} {folded}
			{agentCounts} {owningRunId} {summary} {lastError} {refreshIcon}
			{projectPathLabel}
			canChangePath={!!onProjectPath}
			canChangeBranch={!!branchSelector}
			onSelect={select}
		/>
		{#if stop}
			<button
				type="button"
				onclick={stop}
				aria-label={m.chat_loading_stop()}
				title={m.chat_loading_stop()}
				class="{TRAY_ACTION_BUTTON_CLASS} {full.has('stop') ? 'px-2.5' : 'w-[32px]'} flex-shrink-0 gap-1.5 font-medium text-muted-foreground hover:text-foreground"
			>
				<Square class="size-3" aria-hidden="true" />
				<span class={full.has('stop') ? 'flex' : 'sr-only'}>
					<span class="w-max inline-block" bind:offsetWidth={labels.stop}>{m.chat_loading_stop()}</span>
				</span>
			</button>
		{/if}
	</div>
</ComposerStatusBarFrame>
