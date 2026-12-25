<script lang="ts">
	import type { Snippet } from 'svelte';
	import Ellipsis from '@lucide/svelte/icons/ellipsis';
	import Network from '@lucide/svelte/icons/network';
	import Workflow from '@lucide/svelte/icons/workflow';
	import GitCommitHorizontal from '@lucide/svelte/icons/git-commit-horizontal';
	import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from '$lib/components/ui/dropdown-menu';
	import { attachProcessingPulse } from '$lib/chat/sessions/processing-pulse';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import { gitSummaryPresentation } from '$lib/components/git/git-summary-presentation';
	import type { OverflowMenuState } from '$lib/components/shared/overflow-menu-state.svelte';
	import type { GitQuickSummaryReady } from '$lib/api/git';
	import type { FoldableTrayAction, TrayAction } from '$lib/chat/composer/composer-status-bar-layout';
	import { TRAY_TARGET_BUTTON_CLASS } from '$lib/chat/composer/composer-status-bar';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		refreshIcon?: Snippet<[string]>;
		anchor: HTMLButtonElement | null;
		menu: OverflowMenuState;
		folded: ReadonlySet<TrayAction>;
		agentCounts?: { total: number; running: number };
		owningRunId?: string | null;
		summary: GitQuickSummaryReady | null;
		lastError: string | null;
		projectPathLabel: string;
		canChangePath: boolean;
		canChangeBranch: boolean;
		onSelect: (id: FoldableTrayAction) => void;
	}

	let {
		anchor = $bindable(),
		menu, folded, onSelect,
		agentCounts, owningRunId = null, summary, lastError, refreshIcon,
		projectPathLabel, canChangePath, canChangeBranch,
	}: Props = $props();

	const hiddenActivity = $derived(folded.has('agents') && !!agentCounts?.running);
	const agentLabel = $derived(agentCounts
		? m.chat_agents_counts({ active: agentCounts.running, total: agentCounts.total })
		: '');
	const overflowLabel = $derived(hiddenActivity
		? m.chat_tray_more_actions() + ' · ' + agentLabel
		: m.chat_tray_more_actions());
</script>

{#if folded.size}
	<DropdownMenu open={menu.open} onOpenChange={menu.setOpen}>
		<DropdownMenuTrigger
			bind:ref={anchor}
			data-composer-overflow="tray"
			data-agents-active={hiddenActivity ? '' : undefined}
			{@attach hiddenActivity ? attachProcessingPulse : undefined}
			title={overflowLabel}
			aria-label={overflowLabel}
			class={TRAY_TARGET_BUTTON_CLASS}
		>
			<Ellipsis class="size-4" />
		</DropdownMenuTrigger>
		<DropdownMenuContent
			align="end" side="top" sideOffset={8} collisionPadding={8}
			class="w-64 max-w-[calc(var(--app-width,100vw)-1rem)]"
			getFocusReturnTarget={() => anchor}
			onCloseAutoFocus={menu.onCloseAutoFocus}
		>
			{#if folded.has('path')}
				<DropdownMenuItem data-composer-control="path" disabled={!canChangePath} onSelect={() => onSelect('path')}>
					<FolderOpen /><span class="truncate" title={projectPathLabel}>{projectPathLabel}</span>
				</DropdownMenuItem>
			{/if}
			{#if folded.has('branch') && summary}
				<DropdownMenuItem data-composer-control="branch" disabled={!canChangeBranch} onSelect={() => onSelect('branch')}>
					{#if refreshIcon}
						{@render refreshIcon('size-4')}
					{:else}
						<GitBranch />
					{/if}
					<span class="truncate">{m.git_branch_selector_trigger_label({ branch: summary.branch || 'HEAD' })}</span>
				</DropdownMenuItem>
			{/if}
			{#if folded.has('agents') && agentCounts}
				<DropdownMenuItem data-composer-control="agents" onSelect={() => onSelect('agents')}>
					<Network />{m.chat_subagent_management_label()} · {agentLabel}
				</DropdownMenuItem>
			{/if}
			{#if folded.has('workflow') && owningRunId}
				<DropdownMenuItem data-composer-control="workflow" data-owning-run-id={owningRunId} onSelect={() => onSelect('workflow')}>
					<Workflow />{m.chat_workflow_tray_label()}
				</DropdownMenuItem>
			{/if}
			{#if folded.has('commit')}
				<DropdownMenuItem data-composer-control="commit" onSelect={() => onSelect('commit')}>
					{#if refreshIcon}
						{@render refreshIcon('size-4')}
					{:else}
						<GitCommitHorizontal />
					{/if}
					<span class="truncate">{gitSummaryPresentation(summary, lastError).description}</span>
				</DropdownMenuItem>
			{/if}
		</DropdownMenuContent>
	</DropdownMenu>
{/if}
