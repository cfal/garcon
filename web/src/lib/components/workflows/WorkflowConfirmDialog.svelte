<script lang="ts">
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';

	let {
		title,
		description,
		confirmLabel,
		destructive = false,
		onconfirm,
		onclose,
	}: {
		title: string;
		description: string;
		confirmLabel: string;
		destructive?: boolean;
		onconfirm: () => Promise<boolean>;
		onclose: () => void;
	} = $props();
	let busy = $state(false);

	async function confirm(): Promise<void> {
		if (busy) return;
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
	onOpenChange={(open) => {
		if (!open && !busy) onclose();
	}}
>
	<Dialog.Content class="sm:max-w-md">
		<Dialog.Header>
			<Dialog.Title>{title}</Dialog.Title>
			<Dialog.Description>{description}</Dialog.Description>
		</Dialog.Header>
		<Dialog.Footer>
			<button type="button" class="workflow-button" disabled={busy} onclick={onclose}
				>{m.workflow_cancel()}</button
			>
			<button
				type="button"
				class="workflow-button"
				class:workflow-button-destructive={destructive}
				class:workflow-button-primary={!destructive}
				disabled={busy}
				onclick={() => void confirm()}>{confirmLabel}</button
			>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
