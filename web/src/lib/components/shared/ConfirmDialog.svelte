<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { MouseEventHandler } from 'svelte/elements';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';

	interface Props {
		open: boolean;
		title: string | Snippet;
		description: string | Snippet;
		cancelLabel: string;
		confirmLabel: string;
		cancelVariant?: 'outline' | 'secondary' | 'ghost';
		initialFocus?: 'cancel' | 'confirm';
		showCloseButton?: boolean;
		compact?: boolean;
		pending?: boolean;
		confirmDisabled?: boolean;
		error?: string | null;
		onCancel: () => void;
		onConfirm: MouseEventHandler<HTMLElement>;
	}

	let {
		open,
		title,
		description,
		cancelLabel,
		confirmLabel,
		cancelVariant = 'outline',
		initialFocus,
		showCloseButton = true,
		compact = false,
		pending = false,
		confirmDisabled = false,
		error,
		onCancel,
		onConfirm,
	}: Props = $props();

	let cancelButton = $state<HTMLButtonElement | null>(null);
	let confirmButton = $state<HTMLButtonElement | null>(null);

	function focusOnOpen(event: Event) {
		if (!initialFocus) return;
		event.preventDefault();
		(initialFocus === 'confirm' ? confirmButton : cancelButton)?.focus();
	}
</script>

<Dialog.Root
	{open}
	requestClose={() => {
		if (!pending) onCancel();
	}}
>
	<Dialog.Content
		class={compact ? 'sm:max-w-md' : 'sm:max-w-lg'}
		{showCloseButton}
		onOpenAutoFocus={focusOnOpen}
	>
		<Dialog.Header class="min-w-0">
			<Dialog.Title class="min-w-0">
				{#if typeof title === 'string'}{title}{:else}{@render title()}{/if}
			</Dialog.Title>
			<Dialog.Description class="min-w-0 max-w-full">
				{#if typeof description === 'string'}{description}{:else}{@render description()}{/if}
			</Dialog.Description>
		</Dialog.Header>
		{#if error}
			<p role="alert" class="text-sm text-destructive">{error}</p>
		{/if}
		<Dialog.Footer>
			<Button bind:ref={cancelButton} variant={cancelVariant} disabled={pending} onclick={onCancel}>
				{cancelLabel}
			</Button>
			<Button
				bind:ref={confirmButton}
				variant="destructive"
				disabled={pending || confirmDisabled}
				onclick={onConfirm}
			>
				{confirmLabel}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
