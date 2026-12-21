<script lang="ts">
	import { untrack } from 'svelte';
	import { getMinuteClock } from '$lib/context';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import GitPullRequest from '@lucide/svelte/icons/git-pull-request';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import Search from '@lucide/svelte/icons/search';
	import Settings2 from '@lucide/svelte/icons/settings-2';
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
	import PullRequestConnectionsDialog from './PullRequestConnectionsDialog.svelte';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp';

	interface PullRequestsPanelProps {
		controller: PullRequestsStore;
		isMobile?: boolean;
		focusPull?: { connectionId: string; number: number } | null;
	}

	let { controller: pullRequests, isMobile = false, focusPull = null }: PullRequestsPanelProps = $props();
	let handledPull: string | null = null;
	let missingPull = $state(false);
	$effect(() => {
		const focus = focusPull;
		if (!focus) {
			handledPull = null;
			missingPull = false;
			return;
		}
		const key = `${focus.connectionId}:${focus.number}`;
		if (handledPull === key || !pullRequests.ready || pullRequests.refreshing) return;
		handledPull = key;
		const connected = pullRequests.connections.some((item) => item.id === focus.connectionId);
		const entry = pullRequests.entries.find((item) => item.repositoryId === focus.connectionId && item.pull.number === focus.number);
		untrack(() => {
			if (connected) pullRequests.repositoryFilter = focus.connectionId;
			if (entry) pullRequests.select(entry);
			else pullRequests.clearSelection();
		});
		missingPull = !entry;
	});

	const groups = $derived(pullRequests.groups.filter((group) => group.entries.length > 0));
	const isFiltered = $derived(
		Boolean(pullRequests.query) || pullRequests.repositoryFilter !== null,
	);
	const showsRepositoryNames = $derived(pullRequests.connections.length > 1);
	const hasScanFailures = $derived(
		pullRequests.hasListErrors ||
			pullRequests.connections.some(
				(repository) =>
					repository.scan.status === 'failed' || repository.scan.status === 'executor-unavailable',
			),
	);
	const hasSelection = $derived(pullRequests.hasSelection);
	const groupLabels: Record<PullRequestInboxGroupId, () => string> = {
		'needs-my-review': m.pull_request_inbox_needs_my_review,
		'authored-by-me': m.pull_request_inbox_authored_by_me,
		'needs-team-review': m.pull_request_inbox_needs_team_review,
		'other-open': m.pull_request_inbox_other_open,
	};
	let collapsedGroups = $state.raw<Set<PullRequestInboxGroupId>>(new Set());
	let repositoriesOpen = $state(false);
	let connectImmediately = $state(false);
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

	const updatedAge = $derived.by(() => {
		const scannedAt = pullRequests.connections
			.map((repository) => (repository.scan.status === 'ok' ? repository.scan.scannedAt : null))
			.filter((value): value is string => value !== null)
			.toSorted()[0];
		return formatRelativeTimestamp(scannedAt, currentTime);
	});

	function repositoryName(repositoryId: string): string {
		return showsRepositoryNames ? pullRequests.repositoryLabel(repositoryId) : '';
	}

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
	{#if missingPull}<p role="status" class="border-b border-border px-3 py-1 text-xs">{m.workflow_run_pr_not_listed()}</p>{/if}
	<div class="flex shrink-0 items-center gap-1 border-b border-border px-3 py-2">
		<h2 class="min-w-0 truncate text-base font-semibold text-foreground">
			{m.pull_requests_title()}
		</h2>
		<p
			class="min-w-0 flex-1 truncate px-1 text-xs text-muted-foreground"
			role="status"
			data-pr-inbox-freshness
		>
			{#if pullRequests.isScanning}
				{m.pull_request_inbox_checking()}
			{:else if updatedAge}
				<span title={updatedAge.tooltip}
					>{m.pull_request_inbox_updated({ age: updatedAge.label })}</span
				>
			{/if}
		</p>
		<button
			type="button"
			class="rounded-md p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50"
			aria-label={m.pull_requests_refresh()}
			title={m.pull_requests_refresh()}
			disabled={pullRequests.refreshing}
			onclick={() => void pullRequests.refresh()}
		>
			<RefreshCw class={cn('h-4 w-4', pullRequests.refreshing && 'animate-spin')} />
		</button>
		<button
			type="button"
			class="rounded-md p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
			aria-label={m.pull_request_repositories()}
			title={m.pull_request_repositories()}
			onclick={() => {
				connectImmediately = false;
				repositoriesOpen = true;
			}}
			data-pr-repositories-button
		>
			<Settings2 class="h-4 w-4" />
		</button>
	</div>
	{#if pullRequests.scanError && !repositoriesOpen}
		<p class="border-b border-border px-3 py-2 text-xs text-status-error-foreground" role="alert">
			{pullRequests.scanError}
		</p>
	{/if}
	{#if pullRequests.ready && !pullRequests.error && pullRequests.connections.length === 0}
		<div class="flex min-h-0 flex-1 items-center justify-center p-6" data-pr-inbox-empty>
			<div class="flex max-w-sm flex-col items-center gap-2 text-center">
				<GitPullRequest class="h-8 w-8 text-muted-foreground" />
				<button
					type="button"
					class="mt-2 rounded-md bg-primary px-3 py-1.5 text-sm font-medium text-primary-foreground hover:bg-primary/90 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
					onclick={() => {
						connectImmediately = true;
						repositoriesOpen = true;
					}}
					data-pr-inbox-connect>{m.pull_request_repository_connect()}</button
				>
			</div>
		</div>
	{:else}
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
				{#if pullRequests.connections.length > 1}
					<div class="mx-3 mb-2">
						<select
							class="select-native w-full text-base pointer-fine:text-sm"
							aria-label={m.pull_request_inbox_repository_filter()}
							bind:value={pullRequests.repositoryFilter}
						>
							<option value={null}>{m.pull_request_inbox_all_repositories()}</option>
							{#each pullRequests.connections as repository (repository.id)}
								<option value={repository.id}>{pullRequests.repositoryLabel(repository.id)}</option>
							{/each}
						</select>
					</div>
				{/if}
				<ScrollArea bind:viewportRef={listViewportRef} class="min-h-0 flex-1">
					<div class="flex flex-col gap-3 px-2 pb-3">
						{#if hasScanFailures}
							<p
								class="rounded-md border border-status-warning-border bg-status-warning p-2 text-xs text-status-warning-foreground"
								role="status"
							>
								{m.pull_request_inbox_scan_attention()}
							</p>
						{/if}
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
						{:else if groups.length === 0 && !isFiltered && pullRequests.ready && !pullRequests.error && !hasScanFailures}
							<p class="px-2 py-3 text-sm text-muted-foreground">{m.pull_requests_none()}</p>
						{:else if groups.length === 0 && isFiltered && pullRequests.ready}
							<div class="px-2 py-3 text-sm text-muted-foreground">
								<p>{m.pull_request_inbox_no_matches()}</p>
								<button
									type="button"
									class="mt-2 rounded-md border border-border px-3 py-1.5 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
									onclick={() => {
										pullRequests.query = '';
										pullRequests.repositoryFilter = null;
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
														repositoryName={repositoryName(entry.repositoryId)}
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
	{/if}
</div>

{#if repositoriesOpen}
	<PullRequestConnectionsDialog
		controller={pullRequests}
		initiallyConnecting={connectImmediately}
		onClose={() => (repositoriesOpen = false)}
	/>
{/if}
