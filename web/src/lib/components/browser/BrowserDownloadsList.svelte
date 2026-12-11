<script lang="ts">
	import Download from '@lucide/svelte/icons/download';
	import type { BrowserDownload, BrowserDownloadState } from '$shared/browser';
	import * as m from '$lib/paraglide/messages.js';

	let {
		downloads,
		executorLabel,
	}: { downloads: readonly BrowserDownload[]; executorLabel: string } = $props();

	const uid = $props.id();
	const stateLabels: Record<BrowserDownloadState, () => string> = {
		'in-progress': m.browser_download_in_progress,
		completed: m.browser_download_completed,
		canceled: m.browser_download_canceled,
		denied: m.browser_download_denied,
	};
	const recent = $derived([...downloads].reverse());
</script>

<section
	class="max-h-32 shrink-0 overflow-y-auto border-t border-border bg-muted/40 px-3 py-1.5 text-xs"
	aria-labelledby="{uid}-title"
>
	<h3 id="{uid}-title" class="flex items-center gap-1.5 font-medium text-muted-foreground">
		<Download class="h-3.5 w-3.5" aria-hidden="true" />
		{m.browser_downloads_title({ executor: executorLabel })}
	</h3>
	<ul class="mt-1 space-y-1">
		{#each recent as download (download.id)}
			<svelte:boundary>
				<li class="flex min-w-0 flex-wrap items-baseline gap-x-2">
					<span class="min-w-0 truncate font-medium text-foreground" title={download.url}
						>{download.fileName || download.url}</span
					>
					<span class="shrink-0 text-muted-foreground">{stateLabels[download.state]()}</span>
					{#if download.path}
						<span
							class="min-w-0 basis-full truncate font-mono text-muted-foreground select-text"
							title={download.path}>{download.path}</span
						>
					{/if}
				</li>
				{#snippet failed()}
					<li class="text-muted-foreground">{m.browser_download_unavailable()}</li>
				{/snippet}
			</svelte:boundary>
		{/each}
	</ul>
</section>
