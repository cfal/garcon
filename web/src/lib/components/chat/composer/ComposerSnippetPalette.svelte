<script lang="ts">
	import Check from '@lucide/svelte/icons/check';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Search from '@lucide/svelte/icons/search';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import * as Dialog from '$lib/components/ui/dialog';
	import { getAppShell, getPreambles } from '$lib/context';
	import type { SnippetInsertionHandler } from '$lib/chat/composer/snippet-insertion.js';
	import { catalogPaletteItems, type PaletteItem } from '$lib/snippets/selectable-snippet.js';
	import * as m from '$lib/paraglide/messages.js';
	import PreambleKindIcon from '$lib/components/preambles/PreambleKindIcon.svelte';
	import ComposerSnippetArgumentsStep from './ComposerSnippetArgumentsStep.svelte';
	import { ComposerSnippetPaletteState } from './composer-snippet-palette-state.svelte.js';
	import { flushSync, tick, untrack } from 'svelte';

	interface PaletteScriptAttach {
		readonly onAttach: (item: PaletteItem) => void;
		readonly inSelection: (id: string) => boolean;
	}

	interface Props {
		open: boolean;
		onOpenChange: (open: boolean) => void;
		initialQuery?: string;
		words?: string;
		interactionKey: string;
		contextHint?: string | null;
		insertionError?: string | null;
		onlyPrompts?: boolean;
		thisChatCount?: number;
		scriptAttach?: PaletteScriptAttach;
		onThisChat?: () => void;
		onInsert: SnippetInsertionHandler;
		onCancelled?: () => void;
		onReturnFocus: () => void;
		onOpenLibrary: () => void;
		onEditItem: (item: PaletteItem) => void;
	}

	let {
		open,
		onOpenChange,
		initialQuery = '',
		words = '',
		interactionKey,
		contextHint = null,
		insertionError = null,
		onlyPrompts = false,
		thisChatCount,
		scriptAttach,
		onThisChat,
		onInsert,
		onCancelled,
		onReturnFocus,
		onOpenLibrary,
		onEditItem,
	}: Props = $props();

	const preambles = getPreambles();
	const appShell = getAppShell();
	const uid = $props.id();
	const listId = `${uid}-list`;
	const dialogTitle = $derived(
		onlyPrompts ? m.prompts_add_a_prompt_title() : m.prompts_add_to_message_title(),
	);
	const showThisChat = $derived(!onlyPrompts && Boolean(onThisChat));
	const scriptAttachEnabled = $derived(onlyPrompts ? undefined : scriptAttach);
	const mobileKeyboardVisible = $derived(appShell.isMobile && appShell.keyboardHeight > 0);
	const catalogLoading = $derived(preambles.status === 'loading' && !preambles.hasLoaded);
	const catalogFailed = $derived(preambles.status === 'error' && !preambles.hasLoaded);
	let searchInput = $state<HTMLInputElement | null>(null);
	const paletteItems = $derived(
		!open || catalogLoading || catalogFailed
			? []
			: catalogPaletteItems(preambles.preambles, {
					onlyPrompts: onlyPrompts || !scriptAttachEnabled,
				}),
	);
	const palette = new ComposerSnippetPaletteState(uid, {
		get items() {
			return paletteItems;
		},
		get interactionKey() {
			return interactionKey;
		},
		get words() {
			return words;
		},
		onOpenChange: (nextOpen) => onOpenChange(nextOpen),
		onInsert: (item, argumentsText) => onInsert(item, argumentsText),
		onAttach: (item) => scriptAttachEnabled?.onAttach(item),
		onCancelled: () => onCancelled?.(),
		onReturnFocus: () => onReturnFocus(),
		onOpenLibrary: () => onOpenLibrary(),
		onEditItem: (item) => onEditItem(item),
		get onThisChat() {
			return onThisChat;
		},
	});

	$effect(() => {
		palette.syncOpen(open, initialQuery);
	});

	$effect(() => {
		if (!open) return;
		untrack(() => {
			void preambles.loadInBackground();
		});
	});

	$effect(() => {
		palette.syncInteractionKey(interactionKey, open);
	});

	function handleOpenChange(nextOpen: boolean): void {
		if (nextOpen) onOpenChange(true);
		else flushSync(() => onOpenChange(false));
	}

	function handleBackToSearch(): void {
		palette.closeArguments();
		void tick().then(() => searchInput?.focus({ preventScroll: true }));
	}
</script>

<Dialog.Root {open} onOpenChange={handleOpenChange}>
	<Dialog.Content
		class="flex {palette.argumentsItem
			? 'h-[min(32rem,calc(var(--app-height)-1rem))]'
			: 'h-[min(42rem,calc(var(--app-height)-1rem))]'} w-[calc(var(--app-width,100%)-1rem)] max-w-lg flex-col gap-0 overflow-hidden p-0"
		showCloseButton={true}
		onCloseAutoFocus={(event) => palette.handlePaletteCloseAutoFocus(event)}
	>
		{#if palette.argumentsItem}
			<Dialog.Header
				class="flex shrink-0 flex-row items-center gap-2 border-b border-border px-4 py-3 pr-12 text-left"
			>
				<button
					type="button"
					aria-label={m.prompts_back_button()}
					title={m.prompts_back_button()}
					disabled={palette.argumentsSubmitting}
					onclick={handleBackToSearch}
					class="inline-flex size-8 shrink-0 items-center justify-center rounded-md hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
				>
					<ArrowLeft class="size-4" />
				</button>
				<Dialog.Title class="min-w-0 flex-1 truncate text-base font-semibold">
					{palette.argumentsItem.title}
				</Dialog.Title>
			</Dialog.Header>
			<ComposerSnippetArgumentsStep
				bind:value={palette.argumentsDraft}
				preview={palette.argumentsPreview}
				submitting={palette.argumentsSubmitting}
				{insertionError}
				onSubmit={(text) => palette.submitArguments(text)}
			/>
		{:else}
			<Dialog.Header class="shrink-0 border-b border-border px-5 py-4 pr-12">
				<Dialog.Title>{dialogTitle}</Dialog.Title>
			</Dialog.Header>

			<div class="flex shrink-0 items-center gap-2 border-b border-border px-4 py-3">
				<div class="relative min-w-0 flex-1">
					<Search
						class="pointer-events-none absolute left-3 top-1/2 size-4 -translate-y-1/2 text-muted-foreground"
					/>
					<input
						bind:this={searchInput}
						type="search"
						bind:value={palette.query}
						aria-label={m.prompts_search()}
						placeholder={m.prompts_search()}
						role="combobox"
						aria-expanded="true"
						aria-controls={listId}
						aria-autocomplete="list"
						aria-activedescendant={palette.highlightedItem
							? palette.optionIdFor(palette.highlightedItem.key)
							: undefined}
						oninput={() => palette.resetHighlight()}
						onkeydown={(event) => palette.handleSearchKeyDown(event)}
						autocapitalize="none"
						autocorrect="off"
						class="h-10 w-full rounded-md border border-input bg-background pl-9 pr-3 text-base outline-none focus-visible:ring-2 focus-visible:ring-ring sm:pointer-fine:text-sm"
					/>
				</div>
				{#if showThisChat}
					<button
						type="button"
						onclick={() => palette.openThisChat()}
						class="inline-flex h-10 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-3 text-sm font-medium hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
					>
						<span>{m.prompts_this_chat_count({ count: thisChatCount ?? '…' })}</span>
						<ChevronRight class="size-4" aria-hidden="true" />
					</button>
				{/if}
			</div>

			<div id={listId} role="listbox" class="min-h-0 flex-1 overflow-y-auto p-2">
				{#if catalogLoading}
					<p class="px-3 py-8 text-center text-sm text-muted-foreground">{m.preambles_loading()}</p>
				{:else if catalogFailed}
					<div class="flex flex-col items-center gap-3 px-3 py-8 text-center">
						<p class="text-sm text-destructive">{m.prompts_catalog_load_error()}</p>
						<button
							type="button"
							onclick={() => void preambles.refreshInBackground()}
							class="rounded-md border border-border px-3 py-1.5 text-sm hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
						>
							<RefreshCw class="mr-2 inline size-4" />
							{m.common_retry()}
						</button>
					</div>
				{:else if palette.filteredItems.length === 0}
					<p class="px-3 py-8 text-center text-sm text-muted-foreground">
						{m.prompts_nothing_found()}
					</p>
				{:else}
					<div class="space-y-1">
						{#each palette.filteredItems as item (item.key)}
							<svelte:boundary>
								<div class="flex items-center gap-1">
									<button
										type="button"
										role="option"
										tabindex={-1}
										data-slot="composer-snippet-option"
										id={palette.optionIdFor(item.key)}
										aria-selected={item.key === palette.highlightedItem?.key}
										onclick={() => palette.selectItem(item)}
										onpointermove={(event) => {
											if (event.pointerType === 'mouse') palette.highlight(item.key);
										}}
										class="flex min-h-14 min-w-0 flex-1 items-center gap-3 rounded-md px-3 py-2 text-left {item.key ===
										palette.highlightedItem?.key
											? 'bg-muted'
											: ''} cursor-pointer"
									>
										<span
											role="img"
											aria-label={item.source === 'script'
												? m.prompts_kind_script()
												: m.prompts_kind_prompt()}
											title={item.source === 'script'
												? m.prompts_kind_script()
												: m.prompts_kind_prompt()}
											class="inline-flex shrink-0 items-center self-start pt-0.5"
										>
											<PreambleKindIcon
												id={item.id}
												script={item.source === 'script'}
												class="size-4 text-muted-foreground"
											/>
										</span>
										<span class="min-w-0 flex-1">
											<span class="block truncate text-sm font-medium">{item.shortName}</span>
											<span class="block truncate text-xs text-muted-foreground">{item.detail}</span
											>
										</span>
										{#if item.source === 'script' && scriptAttach?.inSelection(item.id)}
											<span
												class="shrink-0 text-muted-foreground"
												role="img"
												aria-label={m.prompts_in_this_chat_badge()}
												title={m.prompts_in_this_chat_badge()}
											>
												<Check class="size-4" aria-hidden="true" />
											</span>
										{/if}
									</button>
									<button
										type="button"
										aria-label={m.preambles_edit_named({ title: item.title })}
										title={m.preambles_edit_named({ title: item.title })}
										onclick={() => palette.editItem(item)}
										class="hidden size-9 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring pointer-coarse:inline-flex"
									>
										<Pencil class="size-4" aria-hidden="true" />
									</button>
								</div>
								{#snippet failed()}
									<div class="px-3 py-2 text-sm text-destructive">
										{m.preamble_selection_row_unavailable()}
									</div>
								{/snippet}
							</svelte:boundary>
						{/each}
					</div>
				{/if}
			</div>

			{#if palette.highlightedItem && !mobileKeyboardVisible}
				<div class="snippet-template-preview-shell shrink-0 border-t border-border px-4 py-3">
					<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
					<pre
						role="region"
						tabindex="0"
						aria-label={m.snippets_template_preview_label()}
						class="h-24 overflow-y-auto font-mono text-xs leading-4 whitespace-pre-wrap text-muted-foreground sm:h-28">{palette
							.highlightedItem.body}</pre>
				</div>
			{/if}

			{#if contextHint}
				<p class="shrink-0 border-t border-border px-5 py-2 text-xs text-muted-foreground">
					{contextHint}
				</p>
			{/if}

			<div
				class="flex shrink-0 items-center justify-between gap-2 border-t border-border px-4 py-3 text-sm"
			>
				{#if palette.highlightedItem}
					<button
						type="button"
						onclick={() => palette.editHighlighted()}
						class="inline-flex min-w-0 items-center gap-1.5 text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring pointer-coarse:hidden"
					>
						<Pencil class="size-3.5 shrink-0" aria-hidden="true" />
						<span class="truncate">
							{m.prompts_edit_marked({ title: palette.highlightedItem.shortName })}
						</span>
					</button>
				{:else}
					<span></span>
				{/if}
				<button
					type="button"
					onclick={() => palette.openLibrary()}
					class="shrink-0 text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring"
				>
					{m.prompts_all_prompts_and_scripts()}
				</button>
			</div>
		{/if}
	</Dialog.Content>
</Dialog.Root>

<style>
	@media (max-height: 36rem) {
		.snippet-template-preview-shell {
			display: none;
		}
	}
</style>
