<script lang="ts">
	import type { GitVirtualReviewRow } from '$lib/git/review/git-virtual-review-document.svelte.js';
	import type { GitVirtualReviewRowSource } from '$lib/git/review/git-virtual-review-row-source.js';
	import type { GitReviewBodyDemand } from '$lib/git/review/git-review-body-demand.js';
	import GitVirtualDiffViewport from '../GitVirtualDiffViewport.svelte';

	interface GitVirtualDiffViewportTestHostProps {
		source: GitVirtualReviewRowSource;
		pinFileHeaders: boolean;
		throwFileHeader?: boolean;
		layoutIdentity?: string | null;
		reviewDocumentId?: string | null;
		active?: boolean;
		fontSize?: number;
		scrollToRequest?: { filePath: string; token: number } | null;
		overscan?: number;
		onBodyDemand?: (demand: GitReviewBodyDemand) => void;
	}

	let {
		source,
		pinFileHeaders,
		throwFileHeader = false,
		layoutIdentity = 'test-layout',
		reviewDocumentId = 'test-document',
		active = true,
		fontSize = 12,
		scrollToRequest = null,
		overscan,
		onBodyDemand = () => undefined,
	}: GitVirtualDiffViewportTestHostProps = $props();

	function rowLabel(row: GitVirtualReviewRow): string {
		if (throwFileHeader && row.kind === 'file-header') throw new Error('broken header');
		return `${row.kind}:${row.filePath}`;
	}
</script>

{#snippet renderTestRow(row: GitVirtualReviewRow)}
	<div
		data-test-row={row.id}
		data-row-background={row.kind === 'unified-row' ? row.view.bgClass : undefined}
		data-after-line={row.kind === 'unified-row' ? row.view.row.afterLine : undefined}
	>
		{#if row.kind === 'file-header'}
			<button type="button">{rowLabel(row)}</button>
		{:else}
			{rowLabel(row)}
		{/if}
	</div>
{/snippet}

<GitVirtualDiffViewport
	{layoutIdentity}
	{reviewDocumentId}
	{active}
	{source}
	{pinFileHeaders}
	{fontSize}
	{scrollToRequest}
	{overscan}
	{onBodyDemand}
	rowSnippet={renderTestRow}
/>
