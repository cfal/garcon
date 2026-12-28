<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import * as Dialog from '$lib/components/ui/dialog';
	import { Button } from '$lib/components/ui/button';
	import ConfirmDialog from '$lib/components/shared/ConfirmDialog.svelte';
	import { formatFileTreeSize } from '$lib/components/files/file-tree-entry-presentation.js';
	import { getChatSessions, getMinuteClock, getWs } from '$lib/context';
	import type { Preamble } from '$shared/preambles';
	import Loader2 from '@lucide/svelte/icons/loader-2';
	import Plus from '@lucide/svelte/icons/plus';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import * as m from '$lib/paraglide/messages.js';
	import PreambleStorageEntryForm from './PreambleStorageEntryForm.svelte';
	import PreambleStorageEntryRow from './PreambleStorageEntryRow.svelte';
	import { PreambleStorageState } from './preamble-storage-state.svelte.js';

	const STORAGE_MAX_BYTES = 64 * 1024;

	interface Props {
		preamble: Pick<Preamble, 'id' | 'title'>;
		onOpenChat: (chatId: string) => void;
		onClose: () => void;
	}

	let { preamble, onOpenChat, onClose }: Props = $props();
	const sessions = getChatSessions();
	const clock = getMinuteClock();
	const ws = getWs();
	const storage = new PreambleStorageState(untrack(() => preamble.id));
	let content = $state<HTMLElement | null>(null);
	let addButton = $state<HTMLButtonElement | null>(null);
	let confirmDiscard = $state(false);
	const locked = $derived(storage.busy || !ws.isConnected);

	onMount(() => void storage.load());

	function requestClose(): void {
		if (storage.writing) return;
		const draft = storage.draft;
		if (draft && (draft.original ? draft.hasChanges : draft.key || draft.text)) {
			confirmDiscard = true;
			return;
		}
		if (draft) void leaveForm(() => storage.leaveDraft());
		else onClose();
	}

	async function leaveForm(action: () => void | Promise<void>): Promise<void> {
		const key = storage.draft?.key;
		await action();
		if (storage.draft) return;
		await tick();
		const buttons = content?.querySelectorAll<HTMLElement>('[data-storage-key]') ?? [];
		const edited = [...buttons].find((button) => button.dataset.storageKey === key);
		(edited ?? addButton)?.focus();
	}

	function save(): void {
		if (!locked && storage.canSave) void leaveForm(() => storage.save());
	}
</script>

{#snippet offline()}
	{#if !ws.isConnected}
		<p role="status" class="text-sm text-muted-foreground">{m.preamble_storage_offline()}</p>
	{/if}
{/snippet}

<Dialog.Root open {requestClose}>
	<Dialog.Content
		bind:ref={content}
		layout="sheet"
		class="sm:pointer-fine:top-[50%] sm:pointer-fine:h-[min(40rem,calc(var(--app-height)-2rem))] sm:pointer-fine:max-h-[40rem] sm:pointer-fine:w-[calc(var(--app-width,100%)-2rem)] sm:pointer-fine:max-w-2xl sm:pointer-fine:rounded-lg sm:pointer-fine:border"
		showCloseButton={false}
	>
		<Dialog.Header class="shrink-0 border-b border-border px-5 py-4 sm:px-6">
			<Dialog.Title class="min-w-0 break-words">
				{m.preamble_storage_title({ title: preamble.title })}
			</Dialog.Title>
			<Dialog.Description>{m.preamble_storage_description()}</Dialog.Description>
		</Dialog.Header>

		<div
			data-slot="preambles-scroll-body"
			class="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-5 sm:px-6"
			aria-busy={storage.busy}
		>
			{@render offline()}
			{#if storage.draft}
				<PreambleStorageEntryForm
					draft={storage.draft}
					keyError={storage.keyError}
					disabled={storage.writing}
					onSubmit={save}
				/>
			{:else}
				{#if storage.loadError}
					<p role="alert" class="rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
						{storage.loadError}
					</p>
				{/if}
				{#if storage.data?.state === 'unreadable'}
					<p role="alert" class="break-words rounded-md bg-destructive/10 px-3 py-2 text-sm text-destructive">
						{m.preamble_storage_unreadable({ error: storage.data.error })}
					</p>
				{:else if storage.data}
					<div class="flex flex-wrap items-center justify-between gap-2">
						<Button bind:ref={addButton} onclick={() => storage.add()} disabled={locked}>
							<Plus class="mr-2 h-4 w-4" />
							{m.preamble_storage_add()}
						</Button>
						<div class="flex items-center gap-2 text-xs text-muted-foreground">
							<span>
								{m.preamble_storage_total({
									used: formatFileTreeSize(storage.data.totalBytes),
									limit: formatFileTreeSize(STORAGE_MAX_BYTES),
								})}
							</span>
							<Button
								variant="ghost"
								size="icon-sm"
								onclick={() => void storage.load()}
								disabled={locked}
								title={m.common_refresh()}
								aria-label={m.common_refresh()}
							>
								<RefreshCw class={storage.loading ? 'h-4 w-4 animate-spin' : 'h-4 w-4'} />
							</Button>
						</div>
					</div>
					{#if storage.entries.length === 0}
						<p class="py-12 text-center text-sm text-muted-foreground">
							{m.preamble_storage_empty()}
						</p>
					{:else}
						<ul class="divide-y divide-border rounded-md border border-border">
							{#each storage.entries as entry (entry.key)}
								<svelte:boundary>
									<PreambleStorageEntryRow
										{entry}
										chatTitle={entry.chatId ? (sessions.byId[entry.chatId]?.title ?? null) : null}
										currentTime={clock.currentTime}
										disabled={locked}
										onEdit={() => storage.edit(entry)}
										onDelete={() => storage.askDelete(entry)}
										{onOpenChat}
									/>
									{#snippet failed()}
										<li class="px-3 py-2.5 text-sm text-destructive">
											{m.preamble_storage_row_error()}
										</li>
									{/snippet}
								</svelte:boundary>
							{/each}
						</ul>
					{/if}
				{:else if storage.loadError}
					<Button variant="secondary" onclick={() => void storage.load()}>
						{m.common_retry()}
					</Button>
				{:else}
					<div class="flex min-h-48 items-center justify-center text-muted-foreground" role="status">
						<Loader2 class="mr-2 h-5 w-5 animate-spin" />
						{m.common_loading()}
					</div>
				{/if}
			{/if}
		</div>

		<Dialog.Footer class="shrink-0 border-t border-border px-5 py-4 sm:px-6">
			{#if storage.draft?.conflict}
				<Button variant="secondary" onclick={requestClose} disabled={storage.writing}>
					{m.preamble_storage_keep_current()}
				</Button>
				<Button
					onclick={() => void leaveForm(() => storage.replaceCurrent())}
					disabled={locked}
				>
					{storage.writing ? m.common_saving() : m.preamble_storage_save_mine()}
				</Button>
			{:else if storage.draft}
				<Button variant="secondary" onclick={requestClose} disabled={storage.writing}>
					{m.preambles_cancel()}
				</Button>
				<Button onclick={save} disabled={locked || !storage.canSave}>
					{storage.writing ? m.common_saving() : m.common_save()}
				</Button>
			{:else}
				{#if storage.data?.state === 'unreadable' || storage.entries.length > 0}
					<Button
						variant="ghost"
						class="text-destructive hover:text-destructive sm:mr-auto"
						onclick={() => storage.askClear()}
						disabled={locked}
					>
						{m.preamble_storage_clear()}
					</Button>
				{/if}
				<Button variant="secondary" onclick={onClose}>{m.common_close()}</Button>
			{/if}
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>

{#if confirmDiscard}
	<ConfirmDialog
		open
		compact
		title={m.preambles_discard_title()}
		description={m.preamble_storage_discard_description()}
		cancelLabel={m.preambles_cancel()}
		cancelVariant="secondary"
		confirmLabel={m.preamble_storage_discard()}
		onConfirm={() => {
			confirmDiscard = false;
			void leaveForm(() => storage.leaveDraft());
		}}
		onCancel={() => (confirmDiscard = false)}
	/>
{/if}
{#if storage.deleteTarget}
	{@const key = storage.deleteTarget.key}
	{#snippet description()}
		<span class="whitespace-pre-wrap">{m.preamble_storage_delete_confirmation({ key })}</span>
	{/snippet}
	<ConfirmDialog
		open
		compact
		title={m.preamble_storage_delete_title()}
		{description}
		cancelLabel={m.preambles_cancel()}
		cancelVariant="secondary"
		confirmLabel={storage.writing ? m.common_deleting() : m.preamble_storage_delete()}
		pending={storage.writing}
		confirmDisabled={locked}
		error={storage.confirmError}
		onConfirm={() => void storage.confirmDelete()}
		onCancel={() => storage.leaveConfirmation()}
	/>
{/if}
{#if storage.clearTarget}
	<ConfirmDialog
		open
		compact
		title={m.preamble_storage_clear_title()}
		description={m.preamble_storage_clear_confirmation({ title: preamble.title })}
		cancelLabel={m.preambles_cancel()}
		cancelVariant="secondary"
		confirmLabel={storage.writing ? m.common_deleting() : m.preamble_storage_clear()}
		pending={storage.writing}
		confirmDisabled={locked}
		error={storage.confirmError}
		onConfirm={() => void storage.confirmClear()}
		onCancel={() => storage.leaveConfirmation()}
	/>
{/if}
