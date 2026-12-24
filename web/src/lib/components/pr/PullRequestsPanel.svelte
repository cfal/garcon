<script lang="ts">
	import { getMinuteClock } from '$lib/context';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import Search from '@lucide/svelte/icons/search';
	import GitProjectSelector from '../git/GitProjectSelector.svelte';
	import GitProjectContent from '../git/GitProjectContent.svelte';
	import { gitProjectInvalidations } from '$lib/git/surface/git-project-invalidation.svelte.js';
	import { untrack } from 'svelte';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import type { PullRequestsStore } from '$lib/git/pull-requests/pull-requests-store.svelte.js';
	import {
		inboxEntryKey,
		type PullRequestInboxGroupId,
	} from '$lib/git/pull-requests/pull-request-inbox.js';
	import { ScrollArea } from '$lib/components/ui/scroll-area';
	import { cn } from '$lib/utils/cn';
	import * as m from '$lib/paraglide/messages.js';
	import {
		containerPresentationForWidth,
		observeContainerWidth,
		type ContainerPresentation,
	} from '$lib/components/shared/container-presentation.js';
	import { registerNativeWorkspaceScrollRegion } from '$lib/workspace/workspace-scroll-region.js';
	import PullRequestInboxRow from './PullRequestInboxRow.svelte';
	import PullRequestDetailPanel from './PullRequestDetailPanel.svelte';
	interface PullRequestsPanelProps {
		controller: PullRequestsStore;
		isMobile?: boolean;
	}

	let { controller: pullRequests, isMobile = false }: PullRequestsPanelProps = $props();

	const groups = $derived(pullRequests.groups.filter((group) => group.entries.length > 0));
	const selection = $derived(pullRequests.selection);
	const isFiltered = $derived(Boolean(pullRequests.query));
	let lastExecutor: string | undefined;
	let lastVersion: number | undefined;
	$effect(() => {
		const executor = selection.target?.executorId;
		const version = executor ? gitProjectInvalidations.version(executor) : undefined;
		if (executor && executor === lastExecutor && version !== lastVersion)
			untrack(() => void pullRequests.refresh());
		lastExecutor = executor;
		lastVersion = version;
	});
	const hasSelection = $derived(pullRequests.hasSelection);
	const groupLabels: Record<PullRequestInboxGroupId, () => string> = {
		'needs-my-review': m.pull_request_inbox_needs_my_review,
		'authored-by-me': m.pull_request_inbox_authored_by_me,
		'needs-team-review': m.pull_request_inbox_needs_team_review,
		'other-open': m.pull_request_inbox_other_open,
	};
	let collapsedGroups = $state.raw<Set<PullRequestInboxGroupId>>(new Set());
	const minuteClock = getMinuteClock();
	const currentTime = $derived(minuteClock.currentTime);

	const containerBreakpoints = { compactMinWidth: 720, wideMinWidth: 960 } as const;
	let containerWidth = $state(0);
	const observePanelWidth = observeContainerWidth((width) => {
		containerWidth = width;
	});
	const containerPresentation = $derived<ContainerPresentation>(
		isMobile ? 'narrow' : containerPresentationForWidth(containerWidth, containerBreakpoints),
	);
	let listViewportRef = $state<HTMLElement | null>(null);
	const listHidden = $derived(containerPresentation === 'narrow' && hasSelection);
	const detailHidden = $derived(containerPresentation === 'narrow' && !hasSelection);

	$effect(() => {
		const region = listViewportRef;
		if (!region) return;
		return registerNativeWorkspaceScrollRegion(region, 'contextual');
	});

	function toggleGroup(id: PullRequestInboxGroupId): void {
		const next = new Set(collapsedGroups);
		if (next.has(id)) next.delete(id);
		else next.add(id);
		collapsedGroups = next;
	}
</script>

<div
	class="flex h-full min-w-0 flex-col"
	data-pr-panel
	data-pr-layout={containerPresentation}
	{@attach observePanelWidth}
>
	<div class="flex shrink-0 items-center gap-1 border-b border-border px-3 py-2">
		<GitProjectSelector
			{selection}
			path={selection.projectPath}
			{isMobile}
			onSelectExecutor={(id) => void selection.selectExecutor(id)}
			onSelectFolder={(candidate) =>
				selection.selectResolvedProject({
					executorId: selection.executorId,
					projectPath: candidate.projectPath,
				})}
			onGoToChatProject={() => selection.goToChatProject()}
		/>
		<button
			type="button"
			class="rounded-md p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50"
			aria-label={m.pull_requests_refresh()}
			title={m.pull_requests_refresh()}
			disabled={pullRequests.refreshing || selection.projectState.kind !== 'available'}
			onclick={() => void pullRequests.refresh()}
		>
			<RefreshCw class={cn('h-4 w-4', pullRequests.refreshing && 'animate-spin')} />
		</button>
	</div>
	<GitProjectContent {selection}>
		<div class="flex min-h-0 min-w-0 flex-1">
			<div
				class={cn(
					'flex h-full min-h-0 flex-col border-border',
					containerPresentation === 'narrow' && 'w-full',
					containerPresentation === 'compact' && 'w-64 flex-shrink-0 border-r',
					containerPresentation === 'wide' && 'w-80 flex-shrink-0 border-r',
					listHidden && 'hidden',
				)}
				aria-hidden={listHidden}
				inert={listHidden}
				data-pr-list
			>
				<label
					class="mx-3 mt-3 mb-2 flex shrink-0 items-center gap-2 rounded-full bg-muted px-3 py-1.5"
				>
					<Search class="h-4 w-4 shrink-0 text-muted-foreground" />
					<input
						class="min-w-0 flex-1 bg-transparent text-base text-foreground pointer-fine:text-sm outline-none placeholder:text-muted-foreground"
						placeholder={m.pull_request_inbox_search()}
						aria-label={m.pull_request_inbox_search()}
						bind:value={pullRequests.query}
					/>
				</label>
				<ScrollArea bind:viewportRef={listViewportRef} class="min-h-0 flex-1">
					<div class="flex flex-col gap-3 px-2 pb-3">
						{#if pullRequests.error}
							<div class="px-2 py-3 text-xs text-muted-foreground" role="alert">
								<p>{pullRequests.error}</p>
								<button
									type="button"
									class="mt-2 rounded-md border border-border px-2.5 py-1 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
									onclick={() => void pullRequests.refresh()}>{m.common_retry()}</button
								>
							</div>
						{/if}
						{#if !pullRequests.ready && !pullRequests.error}
							<p class="px-2 py-3 text-xs text-muted-foreground">{m.pull_requests_loading()}</p>
						{:else if groups.length === 0 && !isFiltered && pullRequests.ready && !pullRequests.error}
							<p class="px-2 py-3 text-sm text-muted-foreground">{m.pull_requests_none()}</p>
						{:else if groups.length === 0 && isFiltered && pullRequests.ready}
							<div class="px-2 py-3 text-sm text-muted-foreground">
								<p>{m.pull_request_inbox_no_matches()}</p>
								<button
									type="button"
									class="mt-2 rounded-md border border-border px-3 py-1.5 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
									onclick={() => {
										pullRequests.query = '';
									}}
								>
									{m.pull_request_inbox_clear_filters()}
								</button>
							</div>
						{:else}
							{#each groups as group (group.id)}
								{@const collapsed = collapsedGroups.has(group.id)}
								<section data-pr-inbox-group={group.id}>
									<div class="flex items-center gap-1 px-2 py-1">
										<button
											type="button"
											class="flex min-w-0 flex-1 items-center gap-1 rounded text-left text-sm text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
											aria-expanded={!collapsed}
											onclick={() => toggleGroup(group.id)}
										>
											<span class="truncate">{groupLabels[group.id]()}</span>
											<ChevronDown
												class={cn(
													'h-3.5 w-3.5 shrink-0 transition-transform',
													collapsed && '-rotate-90',
												)}
											/>
											<span class="ml-auto text-xs tabular-nums">{group.entries.length}</span>
										</button>
									</div>
									{#if !collapsed}
										<div class="flex flex-col gap-0.5">
											{#each group.entries as entry (inboxEntryKey(entry))}
												<svelte:boundary>
													<PullRequestInboxRow
														{entry}
														repositoryName=""
														selected={pullRequests.selectedKey === inboxEntryKey(entry)}
														{currentTime}
														onSelect={() => pullRequests.select(entry)}
													/>
													{#snippet failed()}
														<p class="px-2 text-xs text-muted-foreground">
															{m.pull_request_load_failed()}
														</p>
													{/snippet}
												</svelte:boundary>
											{/each}
										</div>
									{/if}
								</section>
							{/each}
						{/if}
					</div>
				</ScrollArea>
			</div>
			<div
				class={cn('flex h-full min-h-0 min-w-0 flex-1 flex-col', detailHidden && 'hidden')}
				aria-hidden={detailHidden}
				inert={detailHidden}
				data-pr-detail
			>
				{#if hasSelection}
					{#if containerPresentation === 'narrow'}
						<button
							type="button"
							class="flex flex-shrink-0 items-center gap-1 border-b border-border px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground focus-visible:outline-none"
							onclick={() => pullRequests.clearSelection()}
						>
							<ArrowLeft class="h-3.5 w-3.5" />
							{m.pull_requests_all()}
						</button>
					{/if}
					<div class="min-h-0 flex-1">
						<PullRequestDetailPanel
							controller={pullRequests}
							{currentTime}
							onClose={containerPresentation === 'narrow'
								? undefined
								: () => pullRequests.clearSelection()}
						/>
					</div>
				{:else}
					<div
						class="flex h-full flex-col items-center justify-center gap-2 p-6 text-center text-muted-foreground"
					>
						<GitPullRequest class="h-8 w-8 opacity-40" />
						<p class="text-sm">{m.pull_requests_select()}</p>
					</div>
				{/if}
			</div>
		</div>
	</GitProjectContent>
</div>
