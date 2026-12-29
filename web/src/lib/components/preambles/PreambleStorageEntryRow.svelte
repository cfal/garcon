<script lang="ts">
	import { Button } from '$lib/components/ui/button';
	import { formatFileTreeSize } from '$lib/components/files/file-tree-entry-presentation.js';
	import type { PreambleDataEntry } from '$shared/preamble-data';
	import { preambleDataPreview } from './preamble-storage-state.svelte.js';
	import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp.js';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		entry: PreambleDataEntry;
		chatTitle: string | null;
		currentTime: Date;
		disabled: boolean;
		onEdit: () => void;
		onDelete: () => void;
		onOpenChat: (chatId: string) => void;
	}

	let { entry, chatTitle, currentTime, disabled, onEdit, onDelete, onOpenChat }: Props = $props();
	const changed = $derived(formatRelativeTimestamp(entry.updatedAt, currentTime));
</script>

<li class="flex min-w-0 items-start gap-2 px-3 py-2.5" data-slot="preamble-storage-entry">
	<div class="min-w-0 flex-1 space-y-0.5">
		<p class="whitespace-pre-wrap break-all font-mono text-sm font-medium text-foreground">{entry.key}</p>
		<p class="truncate font-mono text-xs text-muted-foreground">{preambleDataPreview(entry.value)}</p>
		<div class="flex min-w-0 flex-wrap items-center gap-x-3 text-xs text-muted-foreground">
			<span>{formatFileTreeSize(entry.bytes)}</span>
			{#if changed}
				<time datetime={entry.updatedAt} title={changed.tooltip}>{changed.label}</time>
			{/if}
			{#if entry.chatId && chatTitle !== null}
				{@const chatId = entry.chatId}
				<button
					type="button"
					class="min-w-0 max-w-full truncate rounded-sm pr-0.5 text-foreground underline underline-offset-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
					onclick={() => onOpenChat(chatId)}
				>
					{m.preamble_storage_open_chat({ title: chatTitle })}
				</button>
			{/if}
		</div>
	</div>
	<Button
		variant="ghost"
		size="icon-sm"
		data-storage-key={entry.key}
		onclick={onEdit}
		{disabled}
		title={m.preambles_edit_named({ title: entry.key })}
		aria-label={m.preambles_edit_named({ title: entry.key })}
	>
		<Pencil class="h-4 w-4" />
	</Button>
	<Button
		variant="ghost"
		size="icon-sm"
		class="text-destructive hover:text-destructive"
		onclick={onDelete}
		{disabled}
		title={m.preamble_storage_delete_named({ key: entry.key })}
		aria-label={m.preamble_storage_delete_named({ key: entry.key })}
	>
		<Trash2 class="h-4 w-4" />
	</Button>
</li>
