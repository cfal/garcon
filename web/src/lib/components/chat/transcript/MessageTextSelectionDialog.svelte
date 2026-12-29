<script lang="ts">
	import { onDestroy } from 'svelte';
	import * as m from '$lib/paraglide/messages.js';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import Copy from '@lucide/svelte/icons/copy';
	import Check from '@lucide/svelte/icons/check';
	import TextSelect from '@lucide/svelte/icons/text-select';
	import { ChatClipboardFeedback } from '../chat-clipboard-feedback.svelte.js';

	interface Props {
		open: boolean;
		text: string;
		onClose: () => void;
	}

	let { open, text, onClose }: Props = $props();

	let textSurfaceRef = $state<HTMLElement | null>(null);
	let copyButton = $state<HTMLButtonElement | HTMLAnchorElement | null>(null);
	let pendingSelectedText: string | null = null;
	const clipboard = new ChatClipboardFeedback();

	function handleOpenChange(nextOpen: boolean): void {
		if (!nextOpen) onClose();
	}

	$effect(() => {
		if (!open) {
			pendingSelectedText = null;
			clipboard.reset();
		}
	});

	function selectAllDialogText(): void {
		const surface = textSurfaceRef;
		if (!surface || typeof window === 'undefined') return;
		const selection = window.getSelection();
		if (!selection) return;
		const range = document.createRange();
		range.selectNodeContents(surface);
		selection.removeAllRanges();
		selection.addRange(range);
	}

	function selectedDialogText(): string | null {
		const selection = window.getSelection();
		if (!textSurfaceRef || !selection || selection.isCollapsed || !selection.rangeCount) return null;
		for (let i = 0; i < selection.rangeCount; i++) {
			const range = selection.getRangeAt(i);
			if (!textSurfaceRef.contains(range.startContainer) || !textSurfaceRef.contains(range.endContainer)) {
				return null;
			}
		}
		const selected = selection.toString();
		return selected.length ? selected : null;
	}

	function handleCopy(event: ClipboardEvent): void {
		if (!event.clipboardData) return;
		const selected = selectedDialogText();
		if (selected === null) return;
		event.preventDefault();
		event.clipboardData.clearData();
		event.clipboardData.setData('text/plain', selected);
	}

	function clearPendingSelection(): void {
		pendingSelectedText = null;
	}

	function copyDialogText(event: MouseEvent): Promise<void> {
		const container = (event.currentTarget as HTMLElement)?.closest('[role="dialog"]') ?? undefined;
		const value = selectedDialogText() ?? pendingSelectedText ?? text;
		pendingSelectedText = null;
		return clipboard.copy(value, container);
	}

	onDestroy(() => clipboard.reset());
</script>

<Dialog.Root {open} onOpenChange={handleOpenChange}>
	<Dialog.Content
		onpointerdowncapture={(event) => {
			if (!(event.target instanceof Node && copyButton?.contains(event.target))) clearPendingSelection();
		}}
		class="flex max-h-[calc(var(--app-height,100dvh)*0.85)] flex-col overflow-hidden sm:max-w-2xl"
	>
		<Dialog.Header class="shrink-0">
			<Dialog.Title>{m.chat_message_select_text_dialog_title()}</Dialog.Title>
			<Dialog.Description class="sr-only">
				{m.chat_message_select_text_dialog_description()}
			</Dialog.Description>
		</Dialog.Header>

		<pre
			bind:this={textSurfaceRef}
			oncopy={handleCopy}
			role="region"
			aria-label={m.chat_message_select_text_dialog_title()}
			class="typography-chat-source min-h-0 flex-1 select-text overflow-y-auto whitespace-pre-wrap break-words rounded-md border border-input bg-background p-3 font-mono text-sm leading-relaxed text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">{text}</pre>

		<Dialog.Footer class="shrink-0">
			<Button variant="outline" onclick={onClose}>{m.sidebar_actions_cancel()}</Button>
			<Button variant="outline" onclick={selectAllDialogText}>
				<TextSelect class="size-4" />
				{m.chat_message_select_text_select_all()}
			</Button>
			<Button
				bind:ref={copyButton}
				onpointerdown={() => { pendingSelectedText = selectedDialogText(); }}
				onpointercancel={clearPendingSelection}
				onkeydown={clearPendingSelection}
				onclick={copyDialogText}
				variant={clipboard.copied ? 'outline' : 'default'}
			>
				{#if clipboard.copied}
					<Check class="size-4" />
					{m.chat_message_select_text_copied()}
				{:else}
					<Copy class="size-4" />
					{m.chat_message_select_text_copy()}
				{/if}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
