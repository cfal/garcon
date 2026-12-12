<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import * as m from '$lib/paraglide/messages.js';

	let {
		title,
		description,
		children,
		onSave,
		onClose,
		getFocusReturnTarget,
		saveDisabled = false,
	}: {
		title: string;
		description: string;
		children: Snippet<[saving: boolean]>;
		onSave: (signal: AbortSignal) => Promise<void>;
		onClose: () => void;
		getFocusReturnTarget: () => HTMLElement | null;
		saveDisabled?: boolean;
	} = $props();

	let request = $state.raw<AbortController | null>(null);
	let saveError = $state<string | null>(null);

	$effect(() => () => request?.abort());

	function requestClose(): void {
		if (!request) onClose();
	}

	async function save(event: SubmitEvent): Promise<void> {
		event.preventDefault();
		if (request || saveDisabled) return;
		const operation = new AbortController();
		request = operation;
		saveError = null;
		try {
			await onSave(operation.signal);
			if (!operation.signal.aborted) onClose();
		} catch (error) {
			if (!operation.signal.aborted) {
				saveError = error instanceof Error ? error.message : m.settings_save_failed();
			}
		} finally {
			if (!operation.signal.aborted) request = null;
		}
	}
</script>

<Dialog.Root open {requestClose}>
	<Dialog.Content
		data-permission-dialog
		class="max-h-[calc(100dvh-2rem)] overflow-y-auto p-4 sm:max-w-lg sm:p-6"
		showCloseButton={!request}
		onCloseAutoFocus={(event) => {
			event.preventDefault();
			const target = getFocusReturnTarget();
			if (target?.isConnected) target.focus({ preventScroll: true });
		}}
	>
		<Dialog.Header class="min-w-0 pe-8">
			<Dialog.Title class="wrap-anywhere">{title}</Dialog.Title>
			<Dialog.Description class="wrap-anywhere">{description}</Dialog.Description>
		</Dialog.Header>
		<form class="grid min-w-0 gap-4" onsubmit={save}>
			{@render children(request !== null)}
			{#if saveError}<p role="alert" class="wrap-anywhere text-sm text-destructive">{saveError}</p>{/if}
			<Dialog.Footer>
				<Button type="button" variant="outline" disabled={request !== null} onclick={requestClose}>
					{m.common_cancel()}
				</Button>
				<Button type="submit" disabled={request !== null || saveDisabled}>
					{request ? m.common_saving() : m.common_save()}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
