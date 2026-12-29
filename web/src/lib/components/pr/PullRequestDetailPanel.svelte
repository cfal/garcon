<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import TriangleAlert from '@lucide/svelte/icons/triangle-alert';
	import type {
		PullRequestDetailTab,
		PullRequestsStore,
	} from '$lib/git/pull-requests/pull-requests-store.svelte.js';
	import { cn } from '$lib/utils/cn';
	import Markdown from '$lib/components/rich-text/Markdown.svelte';
	import PullRequestHeader from './PullRequestHeader.svelte';
	import PullRequestChangesTab from './PullRequestChangesTab.svelte';
	import PullRequestChecksTab from './PullRequestChecksTab.svelte';
	import { formatLocale } from '$lib/utils/format-locale';

	interface PullRequestDetailPanelProps {
		controller: PullRequestsStore;
		currentTime: Date;
		onClose?: () => void;
	}

	let { controller: pullRequests, currentTime, onClose }: PullRequestDetailPanelProps = $props();
	const entry = $derived(pullRequests.selectedEntry);
	const detail = $derived(pullRequests.detail);
	const decisionLabels = {
		approved: m.pull_request_github_approved,
		changes_requested: m.pull_request_github_changes_requested,
		review_required: m.pull_request_github_review_required,
	};
	const decision = $derived(detail ? detail.reviewDecision : entry?.pull.reviewDecision);
	const tabs: { id: PullRequestDetailTab; label: () => string }[] = [
		{ id: 'overview', label: m.pull_request_tab_overview },
		{ id: 'changes', label: m.pull_request_tab_changes },
		{ id: 'checks', label: m.pull_request_tab_checks },
	];

	function handleTabKeydown(event: KeyboardEvent, index: number): void {
		if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return;
		event.preventDefault();
		const next = tabs[(index + (event.key === 'ArrowRight' ? 1 : tabs.length - 1)) % tabs.length];
		pullRequests.tab = next.id;
		(event.currentTarget as HTMLElement).parentElement
			?.querySelector<HTMLElement>(`[data-pr-tab="${next.id}"]`)
			?.focus();
	}
</script>

<div class="flex h-full flex-col bg-background">
	{#if entry}
		<PullRequestHeader
			pull={entry.pull}
			repositoryName={pullRequests.repositoryLabel}
			{currentTime}
			onRefresh={() => void pullRequests.loadDetail(true)}
			{onClose}
		/>
		<div class="flex shrink-0 items-center gap-1 border-b border-border px-3 py-1.5" role="tablist">
			{#each tabs as tab, index (tab.id)}
				{@const selected = pullRequests.tab === tab.id}
				<button
					type="button"
					role="tab"
					aria-selected={selected}
					tabindex={selected ? 0 : -1}
					class={cn(
						'inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
						selected
							? 'bg-muted font-medium text-foreground'
							: 'text-muted-foreground hover:text-foreground',
					)}
					data-pr-tab={tab.id}
					onclick={() => (pullRequests.tab = tab.id)}
					onkeydown={(event) => handleTabKeydown(event, index)}
				>
					{tab.label()}
					{#if tab.id === 'changes'}
						<span class="text-xs tabular-nums">
							<span class="text-git-added">+{entry.pull.additions.toLocaleString(formatLocale())}</span>
							<span class="text-git-deleted">−{entry.pull.deletions.toLocaleString(formatLocale())}</span>
						</span>
					{/if}
				</button>
			{/each}
		</div>
		<div class="flex min-h-0 flex-1 flex-col" role="tabpanel">
			{#if detail}
				{#if pullRequests.tab === 'overview'}
					<div class="min-h-0 flex-1 overflow-y-auto break-words px-4 py-3">
						{#if decision || entry.pull.reviewRequest}
							<div class="mb-3 flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted-foreground">
								{#if decision}<span>{decisionLabels[decision]()}</span>{/if}
								{#if entry.pull.reviewRequest === 'me'}
									<span>{m.pull_request_inbox_needs_my_review()}</span>
								{:else if entry.pull.reviewRequest === 'team'}
									<span>{m.pull_request_inbox_needs_team_review()}</span>
								{/if}
							</div>
						{/if}
						{#if detail.body.trim()}
							<Markdown source={detail.body} class="markdown-body prose prose-sm max-w-none" />
						{:else}
							<p class="text-sm text-muted-foreground">{m.pull_request_no_description()}</p>
						{/if}
					</div>
				{:else if pullRequests.tab === 'changes'}
					<PullRequestChangesTab {detail} progress={pullRequests.fileProgress} />
				{:else}
					<PullRequestChecksTab checks={detail.checks} />
				{/if}
			{:else if pullRequests.isDetailLoading}
				<div class="flex h-full items-center justify-center text-muted-foreground">
					<LoaderCircle class="h-5 w-5 animate-spin" />
				</div>
			{/if}
			{#if !pullRequests.isDetailLoading && pullRequests.detailError}
				<div
					role="alert"
					class={cn(
						'flex items-center gap-3',
						detail
							? 'shrink-0 border-t border-border px-3 py-2'
							: 'h-full flex-col justify-center p-6 text-center',
					)}
				>
					<TriangleAlert class={cn('shrink-0 text-git-deleted', detail ? 'h-4 w-4' : 'h-6 w-6')} />
					<p class={cn('min-w-0 text-sm break-words text-muted-foreground', detail && 'flex-1')}>
						{pullRequests.detailError}
					</p>
					<button
						type="button"
						class="shrink-0 rounded-md border border-border px-3 py-1.5 text-xs font-medium text-foreground hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
						onclick={() => void pullRequests.loadDetail(true)}
					>
						{m.common_retry()}
					</button>
				</div>
			{/if}
		</div>
	{/if}
</div>
