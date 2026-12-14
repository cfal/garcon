<script lang="ts">
	import type { PullRequestInboxEntry } from '$lib/git/pull-requests/pull-request-inbox.js';
	import { cn } from '$lib/utils/cn';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		entry: PullRequestInboxEntry;
		repositoryName: string;
		selected: boolean;
		currentTime: Date;
		onSelect: () => void;
	}

	let { entry, repositoryName, selected, currentTime, onSelect }: Props = $props();

	const age = $derived(formatRelativeTimestamp(entry.pull.updatedAt, currentTime));
	const reference = $derived(
		repositoryName ? `${repositoryName} #${entry.pull.number}` : `#${entry.pull.number}`,
	);
</script>

<button
	type="button"
	class={cn(
		'flex w-full flex-col gap-1 rounded-lg px-2.5 py-2 text-left transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
		selected ? 'bg-accent text-accent-foreground' : 'hover:bg-accent/50',
	)}
	onclick={onSelect}
	aria-current={selected}
	data-pr-inbox-row={`${entry.repositoryId}#${entry.pull.number}`}
>
	<span class="line-clamp-2 text-[13px] leading-snug text-foreground">
		{entry.pull.title}
		{#if entry.pull.isDraft}
			<span class="text-xs text-muted-foreground">({m.pull_request_draft()})</span>
		{/if}
	</span>
	<span class="flex min-w-0 items-center gap-1 text-xs text-muted-foreground">
		<span class="min-w-0 truncate tabular-nums" title={reference}>{reference}</span>
		<span aria-hidden="true">·</span>
		<span class="min-w-0 truncate">{entry.pull.author}</span>
		{#if age}
			<span aria-hidden="true">·</span>
			<time class="shrink-0" datetime={entry.pull.updatedAt} title={age.tooltip}>{age.label}</time>
		{/if}
	</span>
</button>
