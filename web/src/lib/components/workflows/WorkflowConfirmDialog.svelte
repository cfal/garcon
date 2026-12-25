<script lang="ts">
	import type { Snippet } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';

	let {
		title,
		description,
		confirmLabel,
		destructive = false,
		confirmDisabled = false,
		children,
		onconfirm,
		onclose,
	}: {
		title: string;
		description: string;
		confirmLabel: string;
		destructive?: boolean;
		confirmDisabled?: boolean;
		children?: Snippet;
		onconfirm: () => Promise<boolean>;
		onclose: () => void;
	} = $props();
	let busy = $state(false);

	async function confirm(): Promise<void> {
		if (busy || confirmDisabled) return;
		busy = true;
		try {
			if (await onconfirm()) onclose();
		} finally {
			busy = false;
		}
	}
</script>

<Dialog.Root
	open
	requestClose={() => {
		if (!busy) onclose();
	}}
>
	<Dialog.Content class="max-h-[calc(var(--app-height,100dvh)-2rem)] overflow-y-auto sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>{title}</Dialog.Title>
			<Dialog.Description>{description}</Dialog.Description>
		</Dialog.Header>
		{@render children?.()}
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={busy} onclick={onclose}
				>{m.workflow_cancel()}</button
			>
			<button
				type="button"
				class="workflow-button"
				class:workflow-button-destructive={destructive}
				class:workflow-button-primary={!destructive}
				disabled={busy || confirmDisabled}
				onclick={() => void confirm()}>{confirmLabel}</button
			>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
