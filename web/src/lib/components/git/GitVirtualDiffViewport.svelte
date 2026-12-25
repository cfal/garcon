<script lang="ts">
	import * as m from '$lib/paraglide/messages.js';
	import { onDestroy, type Snippet } from 'svelte';
	import type { GitVirtualReviewRow } from '$lib/git/review/git-virtual-review-document.svelte.js';
	import type { GitVirtualReviewRowSource } from '$lib/git/review/git-virtual-review-row-source.js';
	import type { GitReviewBodyDemand } from '$lib/git/review/git-review-body-demand.js';
	import { GitVirtualDiffViewportState } from './git-virtual-diff-viewport-state.svelte.js';

	interface GitVirtualDiffViewportProps {
		layoutIdentity?: string | null;
		reviewDocumentId?: string | null;
		active?: boolean;
		source: GitVirtualReviewRowSource;
		pinFileHeaders: boolean;
		fontSize: number;
		scrollToRequest: { filePath: string; token: number } | null;
		overscan?: number;
		emptyMessage?: string;
		onBodyDemand: (demand: GitReviewBodyDemand) => void;
		rowSnippet: Snippet<[GitVirtualReviewRow]>;
	}

	let {
		layoutIdentity = null,
		reviewDocumentId = null,
		active = true,
		source,
		pinFileHeaders,
		fontSize,
		scrollToRequest,
		overscan = 18,
		emptyMessage = 'No files match the current filters.',
		onBodyDemand,
		rowSnippet,
	}: GitVirtualDiffViewportProps = $props();

	let viewportRef = $state<HTMLDivElement | null>(null);
	let focusedViewportElement = $state<Element | null>(null);
	const diff = new GitVirtualDiffViewportState({
		get layoutIdentity() {
			return layoutIdentity;
		},
		get reviewDocumentId() {
			return reviewDocumentId;
		},
		get active() {
			return active;
		},
		get source() {
			return source;
		},
		get pinFileHeaders() {
			return pinFileHeaders;
		},
		get fontSize() {
			return fontSize;
		},
		get scrollToRequest() {
			return scrollToRequest;
		},
		get overscan() {
			return overscan;
		},
		get onBodyDemand() {
			return onBodyDemand;
		},
		get viewportRef() {
			return viewportRef;
		},
	});
	diff.watch();
	onDestroy(() => diff.dispose());

	function handleViewportFocusIn(event: FocusEvent): void {
		focusedViewportElement = event.target instanceof Element ? event.target : null;
	}

	function handleViewportFocusOut(event: FocusEvent): void {
		const nextTarget = event.relatedTarget;
		focusedViewportElement =
			nextTarget instanceof Element && viewportRef?.contains(nextTarget) ? nextTarget : null;
	}

	function rowOwnsViewportFocus(rowId: string): boolean {
		const focusedElement = focusedViewportElement;
		if (!focusedElement?.isConnected) return false;
		return (
			focusedElement.closest<HTMLElement>('[data-git-virtual-row]')?.dataset.gitVirtualRowId ===
			rowId
		);
	}
</script>

{#snippet renderRow(row: GitVirtualReviewRow)}
	<svelte:boundary>
		{@render rowSnippet(row)}
		{#snippet failed(error)}
			<div
				class="border border-status-error-border bg-status-error/10 px-3 py-2 text-xs text-status-error-foreground"
			>
				{m.git_diff_row_failed({ error: error instanceof Error ? error.message : String(error) })}
			</div>
		{/snippet}
	</svelte:boundary>
{/snippet}

<div
	bind:this={viewportRef}
	{@attach diff.viewportAttachment}
	{@attach diff.scrollRegionAttachment}
	class="min-h-0 flex-1 overflow-auto bg-muted/15"
	style:overflow-anchor="none"
	data-git-virtual-diff-root
	onfocusin={handleViewportFocusIn}
	onfocusout={handleViewportFocusOut}
>
	{#if source.rowCount === 0}
		<div class="flex h-full items-center justify-center px-4 text-sm text-muted-foreground">
			{emptyMessage}
		</div>
	{:else}
		<div
			class="relative w-full"
			style:height={`${diff.totalHeight}px`}
			data-git-virtual-diff-sizer
			{@attach diff.sizerAttachment}
		>
			{#if diff.pinnedFileHeader}
				<div class="sticky top-0 z-20 h-0" data-git-pinned-file-header-host>
					<div
						class="absolute inset-x-0 top-0"
						data-git-pinned-file-header
						data-file-path={diff.pinnedFileHeader.filePath}
					>
						{@render renderRow(diff.pinnedFileHeader)}
					</div>
				</div>
			{/if}

			<div
				class="absolute inset-x-0"
				style:top={`${diff.windowStart}px`}
				data-git-virtual-row-window
			>
				{#each diff.renderedVirtualItems as rendered (rendered.virtualItem.key)}
					{@const isPinnedOriginal = diff.pinnedFileHeader?.id === rendered.row.id}
					{@const hidePinnedOriginal = isPinnedOriginal && !rowOwnsViewportFocus(rendered.row.id)}
					<div
						data-index={rendered.virtualItem.index}
						data-git-virtual-row
						data-git-virtual-row-id={rendered.row.id}
						aria-hidden={hidePinnedOriginal}
						inert={hidePinnedOriginal}
						{@attach diff.rowAttachment(rendered.virtualItem.key)}
					>
						{@render renderRow(rendered.row)}
					</div>
				{/each}
			</div>
		</div>
	{/if}
</div>
