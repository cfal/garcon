<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import * as m from '$lib/paraglide/messages.js';

	let {
		onConfirm,
		onClose,
	}: {
		/** Resolves once the disk is reset; a rejection keeps the dialog open with its message. */
		onConfirm: () => Promise<void>;
		onClose: () => void;
	} = $props();

	let busy = $state(false);
	let failure = $state<string | null>(null);

	async function confirm(): Promise<void> {
		if (busy) return;
		busy = true;
		failure = null;
		try {
			await onConfirm();
			onClose();
		} catch (error) {
			failure = error instanceof Error ? error.message : String(error);
		} finally {
			busy = false;
		}
	}
</script>

<Dialog.Root open requestClose={() => !busy && onClose()}>
	<Dialog.Content>
		<Dialog.Header>
			<Dialog.Title>{m.linux_vm_reset_disk_title()}</Dialog.Title>
			<Dialog.Description>{m.linux_vm_reset_disk_description()}</Dialog.Description>
		</Dialog.Header>
		{#if failure}
			<p role="alert" class="text-sm text-destructive">{failure}</p>
		{/if}
		<Dialog.Footer>
			<Button type="button" variant="outline" disabled={busy} onclick={onClose}
				>{m.common_cancel()}</Button
			>
			<Button
				type="button"
				variant="destructive"
				disabled={busy}
				aria-busy={busy}
				onclick={() => void confirm()}>{m.linux_vm_reset_disk()}</Button
			>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
