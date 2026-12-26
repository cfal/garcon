<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { observeTypographyScale } from '$lib/theme/typography.js';
	import { observeDisplayMetrics } from '$lib/theme/display-scale.js';
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import * as m from '$lib/paraglide/messages.js';
	import { FixedVirtualWindow } from '$lib/components/virtual/fixed-virtual-window.svelte';
	import SidebarSearchResultRow from './SidebarSearchResultRow.svelte';
	import {
		SEARCH_RESULT_ROW_HEIGHT,
		SEARCH_RESULTS_OVERSCAN,
		SEARCH_RESULTS_VIRTUALIZATION_THRESHOLD,
	} from './sidebar-search-results';
	import type { SidebarSearchResult } from '$lib/sidebar/search/search-result-order.js';
	import type { ChatSearchResult } from '$shared/chat-search';

	interface SidebarSearchResultsProps {
		results: readonly SidebarSearchResult[];
		emptyResultsLabel?: string;
		transcriptMatchesByChatId?: Map<string, ChatSearchResult>;
		currentTime: Date;
		highlightedIndex: number;
		highlightRevealVersion?: number;
		resultsResetVersion?: number;
		revalidationVersion?: number;
		showTranscriptPagination?: boolean;
		hasMoreTranscriptResults?: boolean;
		loadingMoreTranscriptResults?: boolean;
		transcriptSearchPageError?: string | null;
		transcriptSearchRevalidating?: boolean;
		transcriptSearchRevalidationError?: string | null;
		transcriptSearchLimitReached?: boolean;
		transcriptSearchAnnouncement?: string;
		transcriptSearchAnnouncementVersion?: number;
		onSelectChat: (chatId: string) => void;
		onSelectRun?: (runId: string) => void;
		onHighlightChange: (index: number) => void;
		onLoadMoreTranscriptResults?: () => Promise<void> | void;
		onRetryTranscriptSearchRevalidation?: () => Promise<void> | void;
	}

	let {
		results,
		emptyResultsLabel = m.sidebar_chats_no_matching_chats(),
		transcriptMatchesByChatId = new Map(),
		currentTime,
		highlightedIndex,
		highlightRevealVersion = 0,
		resultsResetVersion = 0,
		revalidationVersion = 0,
		showTranscriptPagination = false,
		hasMoreTranscriptResults = false,
		loadingMoreTranscriptResults = false,
		transcriptSearchPageError = null,
		transcriptSearchRevalidating = false,
		transcriptSearchRevalidationError = null,
		transcriptSearchLimitReached = false,
		transcriptSearchAnnouncement = '',
		transcriptSearchAnnouncementVersion = 0,
		onSelectChat,
		onSelectRun,
		onHighlightChange,
		onLoadMoreTranscriptResults,
		onRetryTranscriptSearchRevalidation,
	}: SidebarSearchResultsProps = $props();

	let interfaceScale = $state(1);
	let uiScale = $state(1);
	let densityScale = $state(1);
	$effect(() =>
		observeTypographyScale(document, 'interface', (scale) => {
			interfaceScale = scale;
		}),
	);
	$effect(() =>
		observeDisplayMetrics(document, (metrics) => {
			uiScale = metrics.uiScale;
			densityScale = metrics.densityScale;
		}),
	);
	const rowHeight = $derived(
		Math.ceil(
			(SEARCH_RESULT_ROW_HEIGHT - 30 + 30 * densityScale) * Math.max(1, interfaceScale) * uiScale,
		),
	);
	let previousRowHeight = SEARCH_RESULT_ROW_HEIGHT;
	let viewportRef = $state<HTMLElement | null>(null);
	let sentinelRef = $state<HTMLElement | null>(null);
	let sentinelObserver: IntersectionObserver | null = null;
	let paginationWasBusy = false;
	let previousResultIds: string[] = [];
	let pendingAnchor: { resultId: string; offsetRatio: number; scrollTop: number } | null = null;
	let useVirtualResults = $derived(results.length > SEARCH_RESULTS_VIRTUALIZATION_THRESHOLD);
	let resultsBusy = $derived(loadingMoreTranscriptResults || transcriptSearchRevalidating);
	let footerLabel = $derived.by(() => {
		if (transcriptSearchRevalidating) return m.sidebar_search_updating_results();
		if (transcriptSearchRevalidationError) return m.sidebar_search_retry_update();
		if (loadingMoreTranscriptResults) return m.sidebar_search_loading_more();
		if (transcriptSearchPageError) return m.sidebar_search_retry_more();
		if (transcriptSearchLimitReached) return m.sidebar_search_limit_reached();
		if (hasMoreTranscriptResults) return m.sidebar_search_load_more();
		return m.sidebar_search_all_loaded();
	});
	let footerActionable = $derived(
		Boolean(
			transcriptSearchRevalidationError || transcriptSearchPageError || hasMoreTranscriptResults,
		) && !resultsBusy,
	);
	const virtualWindow = new FixedVirtualWindow({
		get itemCount() {
			return results.length;
		},
		get rowHeight() {
			return rowHeight;
		},
		get overscan() {
			return SEARCH_RESULTS_OVERSCAN;
		},
		get viewportRef() {
			return viewportRef;
		},
		defaultViewportHeight: 560,
	});
	let visibleResults = $derived.by(() =>
		virtualWindow.visibleIndexes
			.map((index) => ({ index, result: results[index] }))
			.filter((entry): entry is { index: number; result: SidebarSearchResult } =>
				Boolean(entry.result),
			),
	);

	function resultTitle(result: SidebarSearchResult): string {
		return result.kind === 'chat'
			? result.chat.title || m.sidebar_chats_unnamed()
			: result.run.name;
	}

	function transcriptMatchFor(result: SidebarSearchResult): ChatSearchResult | undefined {
		return result.kind === 'chat' ? transcriptMatchesByChatId.get(result.chat.id) : undefined;
	}

	function scrollHighlightedIntoView(targetIndex: number, virtualResults: boolean): void {
		if (results.length === 0) return;

		if (!virtualResults) {
			if (targetIndex <= 0 && viewportRef) {
				viewportRef.scrollTop = 0;
			}
			const item = viewportRef?.querySelector<HTMLElement>(`[data-search-index="${targetIndex}"]`);
			item?.scrollIntoView({ block: 'nearest' });
			return;
		}

		virtualWindow.scrollIndexIntoView(targetIndex);
	}

	function requestFooterAction(): Promise<void> {
		if (!showTranscriptPagination || !footerActionable) return Promise.resolve();
		if (transcriptSearchRevalidationError) {
			return Promise.resolve(onRetryTranscriptSearchRevalidation?.());
		}
		return Promise.resolve(onLoadMoreTranscriptResults?.());
	}

	function canLoadAutomatically(): boolean {
		return (
			showTranscriptPagination &&
			hasMoreTranscriptResults &&
			!resultsBusy &&
			!transcriptSearchPageError &&
			!transcriptSearchRevalidationError
		);
	}

	function loadAutomatically(): void {
		if (!canLoadAutomatically()) return;
		void requestFooterAction();
	}

	function refreshSentinelIntersection(): void {
		if (!sentinelObserver || !sentinelRef) return;
		sentinelObserver.unobserve(sentinelRef);
		sentinelObserver.observe(sentinelRef);
	}

	function handleFooterClick(): void {
		if (!footerActionable) return;
		void requestFooterAction();
	}

	$effect(() => {
		const unbind = virtualWindow.bindViewport();
		const unobserve = virtualWindow.observeViewport();
		return () => {
			unobserve?.();
			unbind?.();
		};
	});

	$effect(() => {
		highlightRevealVersion;
		const targetIndex = untrack(() => highlightedIndex);
		const virtualResults = untrack(() => useVirtualResults);
		let active = true;
		const frame = requestAnimationFrame(() => {
			if (!active) return;
			scrollHighlightedIntoView(targetIndex, virtualResults);
		});
		return () => {
			active = false;
			cancelAnimationFrame(frame);
		};
	});

	$effect(() => {
		resultsResetVersion;
		const viewport = untrack(() => viewportRef);
		if (viewport) viewport.scrollTop = 0;
	});

	$effect(() => {
		const viewport = viewportRef;
		const sentinel = sentinelRef;
		if (!viewport || !sentinel || typeof IntersectionObserver === 'undefined') return;
		const observer = new IntersectionObserver(
			(entries) => {
				if (entries.some((entry) => entry.isIntersecting)) loadAutomatically();
			},
			{
				root: viewport,
				rootMargin: `0px 0px ${rowHeight * 6}px 0px`,
			},
		);
		sentinelObserver = observer;
		observer.observe(sentinel);
		return () => {
			if (sentinelObserver === observer) sentinelObserver = null;
			observer.disconnect();
		};
	});

	$effect(() => {
		if (resultsBusy) {
			paginationWasBusy = true;
			return;
		}
		if (!paginationWasBusy) return;
		paginationWasBusy = false;
		if (canLoadAutomatically()) refreshSentinelIntersection();
	});

	$effect.pre(() => {
		rowHeight;
		revalidationVersion;
		const viewport = untrack(() => viewportRef);
		if (!viewport || previousResultIds.length === 0) return;
		const index = Math.min(
			previousResultIds.length - 1,
			Math.max(0, Math.floor(viewport.scrollTop / previousRowHeight)),
		);
		pendingAnchor = {
			resultId: previousResultIds[index],
			offsetRatio: (viewport.scrollTop - index * previousRowHeight) / previousRowHeight,
			scrollTop: viewport.scrollTop,
		};
	});

	$effect(() => {
		const height = rowHeight;
		const currentResults = results;
		const viewport = viewportRef;
		revalidationVersion;
		let disposed = false;
		void tick().then(() => {
			if (disposed || viewport !== viewportRef) return;
			const anchor = pendingAnchor;
			if (viewport && anchor) {
				const index = currentResults.findIndex((result) => result.id === anchor.resultId);
				viewport.scrollTop =
					index >= 0 ? index * height + anchor.offsetRatio * height : anchor.scrollTop;
				virtualWindow.scrollTop = viewport.scrollTop;
			}
			pendingAnchor = null;
			previousRowHeight = height;
			previousResultIds = currentResults.map((result) => result.id);
		});
		return () => {
			disposed = true;
		};
	});
</script>

<div
	bind:this={viewportRef}
	class="min-h-0 flex-1 touch-pan-y overflow-y-auto overscroll-contain pb-[calc(env(safe-area-inset-bottom,0px)+0.75rem)] [-webkit-overflow-scrolling:touch] min-[769px]:pointer-fine:pb-0"
	data-slot="search-dialog-results"
	aria-busy={resultsBusy}
>
	{#if results.length === 0}
		<div class="px-4 py-10 text-center text-sm text-muted-foreground">
			{emptyResultsLabel}
		</div>
	{:else if useVirtualResults}
		<div
			role="listbox"
			class="relative"
			style={`height:${virtualWindow.totalHeight}px;`}
			data-search-dialog-virtual-list
		>
			{#each visibleResults as entry (entry.result.id)}
				<div
					class="absolute left-0 right-0 top-0 overflow-hidden"
					style={`height:${rowHeight}px; transform:translateY(${virtualWindow.getOffset(entry.index)}px);`}
					data-search-dialog-virtual-row={entry.result.id}
				>
					<svelte:boundary>
						<SidebarSearchResultRow
							{rowHeight}
							result={entry.result}
							index={entry.index}
							transcriptMatch={transcriptMatchFor(entry.result)}
							{currentTime}
							isHighlighted={entry.index === highlightedIndex}
							{onSelectChat}
							{onSelectRun}
							{onHighlightChange}
						/>
						{#snippet failed()}
							<div
								class="flex h-full items-center border-b border-border px-3 text-sm text-muted-foreground"
							>
								{resultTitle(entry.result)}
							</div>
						{/snippet}
					</svelte:boundary>
					<div
						class="pointer-events-none absolute inset-x-0 bottom-0 h-px bg-border"
						aria-hidden="true"
						data-search-dialog-row-separator
					></div>
				</div>
			{/each}
		</div>
	{:else}
		<div role="listbox" class="divide-y divide-border">
			{#each results as result, index (result.id)}
				<svelte:boundary>
					<SidebarSearchResultRow
						{result}
						{rowHeight}
						{index}
						transcriptMatch={transcriptMatchFor(result)}
						{currentTime}
						isHighlighted={index === highlightedIndex}
						{onSelectChat}
						{onSelectRun}
						{onHighlightChange}
					/>
					{#snippet failed()}
						<div class="px-3 py-2.5 text-sm text-muted-foreground">
							{resultTitle(result)}
						</div>
					{/snippet}
				</svelte:boundary>
			{/each}
		</div>
	{/if}
	{#if showTranscriptPagination && onLoadMoreTranscriptResults}
		<div bind:this={sentinelRef} class="flex min-h-16 items-center justify-center px-4 py-3">
			<button
				type="button"
				class="inline-flex min-h-9 items-center gap-2 rounded-md border border-border bg-background px-3 py-2 text-sm text-foreground transition-colors hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
				aria-disabled={!footerActionable}
				onclick={handleFooterClick}
			>
				{#if resultsBusy}<Loader2 class="h-4 w-4 animate-spin" aria-hidden="true" />{/if}
				{footerLabel}
			</button>
		</div>
	{/if}
	<div role="status" aria-atomic="true" class="sr-only">
		{#key transcriptSearchAnnouncementVersion}
			<span>{transcriptSearchAnnouncement}</span>
		{/key}
	</div>
</div>
