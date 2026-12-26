<script lang="ts">
	import type { GitReviewBodyDemand } from '$lib/git/review/git-review-body-demand.js';
	import { getLocalSettings } from '$lib/context';
	import * as m from '$lib/paraglide/messages.js';
	import type { GitVirtualReviewRow } from '$lib/git/review/git-virtual-review-document.svelte.js';
	import type { GitVirtualReviewRowSource } from '$lib/git/review/git-virtual-review-row-source.js';
	import type { PullRequestThread as PullRequestThreadData } from '$lib/api/pull-requests.js';
	import GitVirtualDiffRow from '$lib/components/git/GitVirtualDiffRow.svelte';
	import GitVirtualDiffViewport from '$lib/components/git/GitVirtualDiffViewport.svelte';
	import GitVirtualPlaceholderRow from '$lib/components/git/GitVirtualPlaceholderRow.svelte';
	import PullRequestThread from './PullRequestThread.svelte';
	import PullRequestVirtualFileHeader from './PullRequestVirtualFileHeader.svelte';

	interface PullRequestVirtualDiffSurfaceProps {
		documentId: string;
		source: GitVirtualReviewRowSource;
		viewedFiles: ReadonlySet<string>;
		collapsedFiles: ReadonlySet<string>;
		threadsById: ReadonlyMap<string, PullRequestThreadData>;
		threadCountByFile: ReadonlyMap<string, number>;
		onToggleViewed: (filePath: string) => void;
		onToggleCollapsed: (filePath: string) => void;
		onBodyDemand?: (demand: GitReviewBodyDemand) => void;
	}

	let {
		documentId,
		source,
		viewedFiles,
		collapsedFiles,
		threadsById,
		threadCountByFile,
		onToggleViewed,
		onToggleCollapsed,
		onBodyDemand = () => undefined,
	}: PullRequestVirtualDiffSurfaceProps = $props();

	const localSettings = getLocalSettings();
	const fontSize = $derived(Number(localSettings.gitDiffFontSize) || 12);
	const readOnlyInteraction = { kind: 'read-only' as const };
</script>

{#snippet renderRow(row: GitVirtualReviewRow)}
	{#if row.kind === 'file-header'}
		<PullRequestVirtualFileHeader
			{row}
			viewed={viewedFiles.has(row.filePath)}
			collapsed={collapsedFiles.has(row.filePath)}
			threadCount={threadCountByFile.get(row.filePath) ?? 0}
			{onToggleViewed}
			{onToggleCollapsed}
		/>
	{:else if row.kind === 'file-placeholder' || row.kind === 'file-limit' || row.kind === 'collection-limit'}
		<GitVirtualPlaceholderRow {row} />
	{:else if row.kind === 'review-thread'}
		{@const thread = threadsById.get(row.threadId)}
		{#if thread}
			<div class="border-y border-border bg-background px-2 py-1">
				{#if row.showUnanchoredLabel}
					<div class="px-1 py-1 text-[10px] font-medium uppercase text-muted-foreground">
						{m.pull_request_other_comments()}
					</div>
				{/if}
				<PullRequestThread {thread} />
			</div>
		{/if}
	{:else if row.kind === 'unified-row' || row.kind === 'split-row'}
		<GitVirtualDiffRow {row} {fontSize} interaction={readOnlyInteraction} />
	{/if}
{/snippet}

<GitVirtualDiffViewport
	layoutIdentity={documentId}
	reviewDocumentId={documentId}
	active={true}
	{source}
	pinFileHeaders={false}
	overscan={18}
	{fontSize}
	scrollToRequest={null}
	{onBodyDemand}
	rowSnippet={renderRow}
/>
