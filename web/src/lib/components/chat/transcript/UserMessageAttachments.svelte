<script lang="ts">
	import FileText from '@lucide/svelte/icons/file-text';
	import { isImageAttachmentMimeType } from '$shared/attachments';
	import type { ChatImage } from '$shared/chat-types';
	import { onDestroy, tick } from 'svelte';
	import * as m from '$lib/paraglide/messages.js';
	import ZoomViewerDialog from '../../shared/ZoomViewerDialog.svelte';
	import '../../shared/inline-image-thumbnail.css';

	let { attachments, acquireTransientActivity }: {
		attachments: ChatImage[];
		acquireTransientActivity?: (close: () => void) => () => void;
	} = $props();

	interface ViewerEntry {
		index: number;
		name: string;
		source: string;
		title: string;
		trigger: HTMLButtonElement;
		release?: () => void;
	}

	let viewer = $state.raw<ViewerEntry | null>(null);

	function openViewer(index: number, attachment: ChatImage, title: string, trigger: HTMLButtonElement) {
		if (viewer) return;
		const entry: ViewerEntry = {
			index,
			name: attachment.name,
			source: attachment.data,
			title,
			trigger,
		};
		viewer = entry;
		entry.release = acquireTransientActivity?.(() => {
			if (viewer === entry) void closeViewer();
		});
	}

	async function closeViewer() {
		const closing = viewer;
		if (!closing) return;
		viewer = null;
		await tick();
		if (!viewer && closing.trigger.isConnected && document.activeElement === document.body) {
			closing.trigger.focus({ preventScroll: true });
		}
		closing.release?.();
	}

	$effect(() => {
		if (!viewer) return;
		const item = attachments[viewer.index];
		if (!item || item.data !== viewer.source || item.name !== viewer.name || !isImageAttachment(item)) {
			void closeViewer();
		}
	});

	onDestroy(() => viewer?.release?.());

	function stopPropagation(event: Event) {
		event.stopPropagation();
	}

	function isImageAttachment({ data, mimeType }: ChatImage): boolean {
		return isImageAttachmentMimeType(mimeType || data.match(/^data:([^;]+);base64,/)?.[1] || '');
	}
</script>

{#if attachments.length > 0}
	<div class="mt-2 flex flex-wrap items-start gap-2">
		{#each attachments as attachment, index (index)}
			{#if isImageAttachment(attachment)}
				{@const title = attachment.name.trim() || m.image_viewer_title()}
				<button
					type="button"
					class="inline-image-thumbnail min-w-0 cursor-zoom-in rounded-lg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
					aria-label={m.image_open({ name: title })}
					aria-haspopup="dialog"
					onpointerdowncapture={stopPropagation}
					oncontextmenu={stopPropagation}
					onclick={(event) => openViewer(index, attachment, title, event.currentTarget)}
				>
					<img
						src={attachment.data}
						alt={title}
						class="block h-auto max-h-[var(--inline-image-max-height)] w-auto max-w-full rounded-lg object-contain"
					/>
				</button>
			{:else}
				<div class="user-message-attachment flex min-w-0 max-w-full items-center gap-2 rounded-lg border border-border bg-background/70 px-2 py-1.5 text-foreground">
					<FileText class="h-4 w-4 shrink-0 text-muted-foreground" aria-hidden="true" />
					<span class="truncate text-xs">{attachment.name}</span>
				</div>
			{/if}
		{/each}
	</div>
{/if}

{#if viewer}
	<ZoomViewerDialog
		open
		source={viewer.source}
		title={viewer.title}
		description={m.image_viewer_description()}
		viewportLabel={m.image_viewer_viewport()}
		onOpenChange={(open) => { if (!open) void closeViewer(); }}
	/>
{/if}
