<script lang="ts">
	import { untrack } from 'svelte';
	import { Button } from '$lib/components/ui/button';
	import * as Dialog from '$lib/components/ui/dialog';
	import type { RestorablePreamble } from '$shared/preambles';
	import * as m from '$lib/paraglide/messages.js';

	interface Props {
		preambles: readonly RestorablePreamble[];
		pending: boolean;
		error: string | null;
		onRestore: (ids: readonly string[]) => void;
		onClose: () => void;
	}

	let { preambles, pending, error, onRestore, onClose }: Props = $props();
	let selected = $state<ReadonlySet<string>>(
		new Set(untrack(() => preambles.filter((entry) => entry.deleted).map((entry) => entry.id))),
	);
	let selectedIds = $derived(
		preambles.filter((entry) => selected.has(entry.id)).map((entry) => entry.id),
	);

	function toggle(id: string, checked: boolean): void {
		const next = new Set(selected);
		if (checked) next.add(id);
		else next.delete(id);
		selected = next;
	}
</script>

<Dialog.Root open={true} requestClose={() => { if (!pending) onClose(); }}>
	<Dialog.Content class="sm:max-w-lg" showCloseButton={!pending}>
		<Dialog.Header>
			<Dialog.Title>{m.preambles_restore_title()}</Dialog.Title>
			<Dialog.Description>{m.preambles_restore_description()}</Dialog.Description>
		</Dialog.Header>
		<div class="max-h-[50dvh] space-y-2 overflow-y-auto" data-slot="preamble-restore-list">
			{#each preambles as entry (entry.id)}
				<label class="flex cursor-pointer items-start gap-3 rounded-md border border-border p-3 text-sm">
					<input
						type="checkbox"
						class="mt-1 size-4 accent-primary"
						checked={selected.has(entry.id)}
						disabled={pending}
						onchange={(event) => toggle(entry.id, event.currentTarget.checked)}
					/>
					<span class="min-w-0 flex-1">
						<span class="block break-words font-medium text-foreground">{entry.title}</span>
						<span class="text-xs text-muted-foreground">
							{entry.deleted ? m.preambles_restore_deleted() : m.preambles_restore_edited()}
						</span>
					</span>
				</label>
			{/each}
		</div>
		{#if error}
			<p role="alert" class="break-words text-sm text-destructive">{error}</p>
		{/if}
		<Dialog.Footer>
			<Button variant="secondary" disabled={pending} onclick={onClose}>{m.preambles_cancel()}</Button>
			<Button disabled={pending || selectedIds.length === 0} onclick={() => onRestore(selectedIds)}>
				{pending ? m.preambles_restoring() : m.preambles_restore_confirm()}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
