<script lang="ts">
	import Check from '@lucide/svelte/icons/check';
	import SnippetSearchField from '$lib/components/snippets/SnippetSearchField.svelte';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Settings2 from '@lucide/svelte/icons/settings-2';
	import * as Dialog from '$lib/components/ui/dialog';
	import { getAppShell, getLocalSettings, getPreambles, getSnippets } from '$lib/context';
	import type { SnippetInsertionHandler } from '$lib/chat/composer/snippet-insertion.js';
	import { normalizeSnippetTrigger } from '$lib/chat/composer/snippet-trigger.js';
	import {
		selectableSnippetPreview,
		selectableSnippets,
		type SelectableScript,
	} from '$lib/snippets/selectable-snippet.js';
	import * as m from '$lib/paraglide/messages.js';
	import {
		SNIPPET_ARGUMENTS_TOKEN,
		SNIPPET_CHAT_ID_TOKEN,
		SNIPPET_PROJECT_PATH_TOKEN,
		snippetTemplateUsesArguments,
		snippetTemplateUsesChatId,
		snippetTemplateUsesProjectPath,
	} from '$shared/snippets';
	import type { NamedPreamble } from '$lib/chat/composer/chat-draft-store.svelte.js';
	import AttachedPreambleChips from './AttachedPreambleChips.svelte';
	import PreambleKindIcon from '$lib/components/preambles/PreambleKindIcon.svelte';
	import { SCRIPT_TAG_CLASSES, TEXT_PREAMBLE_TAG_CLASSES } from '$lib/utils/tag-colors.js';
	import ComposerSnippetArgumentsDialog from './ComposerSnippetArgumentsDialog.svelte';
	import { ComposerSnippetPaletteState } from './composer-snippet-palette-state.svelte.js';
	import { flushSync, untrack } from 'svelte';

	interface PaletteScripts {
		readonly items: readonly SelectableScript[];
		readonly loading?: boolean;
		readonly error?: string | null;
		readonly removalDisabled?: boolean;
		readonly has: (id: string) => boolean;
		readonly chosen?: readonly (NamedPreamble & { script: boolean })[];
		readonly onAttach: (script: SelectableScript) => boolean;
		readonly onRemove?: (id: string) => void;
	}

	interface Props {
		open: boolean;
		onOpenChange: (open: boolean) => void;
		initialQuery?: string;
		triggerPrefix?: string;
		interactionKey: string;
		contextHint?: string | null;
		insertionError?: string | null;
		onInsert: SnippetInsertionHandler;
		onCancelled?: () => void;
		onReturnFocus: () => void;
		onEditSnippets: () => void;
		scripts?: PaletteScripts;
	}

	let {
		open,
		onOpenChange,
		initialQuery = '',
		triggerPrefix,
		interactionKey,
		contextHint = null,
		insertionError = null,
		onInsert,
		onCancelled,
		onReturnFocus,
		onEditSnippets,
		scripts,
	}: Props = $props();

	const snippets = getSnippets();
	const preambles = getPreambles();
	const appShell = getAppShell();
	const localSettings = getLocalSettings();
	const uid = $props.id();
	const listId = `${uid}-list`;
	const triggerHint = $derived(
		triggerPrefix ?? normalizeSnippetTrigger(localSettings.snippetTrigger),
	);
	const mobileKeyboardVisible = $derived(appShell.isMobile && appShell.keyboardHeight > 0);
	const catalogsLoading = $derived(
		(snippets.status === 'loading' && !snippets.hasLoaded) ||
			(preambles.status === 'loading' && !preambles.hasLoaded),
	);
	const catalogsFailed = $derived(
		(snippets.status === 'error' && !snippets.hasLoaded) ||
			(preambles.status === 'error' && !preambles.hasLoaded),
	);
	const paletteItems = $derived.by(() =>
		catalogsLoading || catalogsFailed
			? []
			: [...selectableSnippets(snippets.snippets, preambles.preambles), ...(scripts?.items ?? [])],
	);
	const palette = new ComposerSnippetPaletteState(uid, {
		get snippets() {
			return paletteItems;
		},
		get interactionKey() {
			return interactionKey;
		},
		get contextAvailable() {
			return contextHint === null;
		},
		onOpenChange: (nextOpen) => onOpenChange(nextOpen),
		onInsert: (snippet, argumentsText) => onInsert(snippet, argumentsText),
		onAttach: (script) => !scripts || scripts.onAttach(script),
		onCancelled: () => onCancelled?.(),
		onReturnFocus: () => onReturnFocus(),
		onEditSnippets: () => onEditSnippets(),
	});

	$effect(() => {
		palette.syncOpen(open, initialQuery);
	});

	$effect(() => {
		if (!open) return;
		untrack(() => {
			void snippets.loadInBackground();
			void preambles.loadInBackground();
		});
	});

	$effect(() => {
		palette.syncInteractionKey(interactionKey, open);
	});

	function retryLoad(): void {
		void snippets.refreshInBackground();
		void preambles.refreshInBackground();
	}

	function handleOpenChange(nextOpen: boolean): void {
		if (nextOpen) onOpenChange(true);
		else flushSync(() => onOpenChange(false));
	}
</script>

<Dialog.Root {open} onOpenChange={handleOpenChange}>
	<Dialog.Content
		class="flex h-[min(42rem,calc(var(--app-height)-1rem))] w-[calc(var(--app-width,100%)-1rem)] max-w-lg flex-col gap-0 overflow-hidden p-0"
		showCloseButton={true}
		onCloseAutoFocus={(event) => palette.handlePaletteCloseAutoFocus(event)}
	>
		<Dialog.Header class="shrink-0 border-b border-border px-5 py-4 pr-12">
			<Dialog.Title>{m.snippets_picker_title()}</Dialog.Title>
			<Dialog.Description>{m.snippets_picker_description()}</Dialog.Description>
		</Dialog.Header>

		<div class="shrink-0 border-b border-border px-4 py-3">
			<SnippetSearchField
				bind:value={palette.query}
				role="combobox"
				aria-expanded="true"
				aria-controls={listId}
				aria-autocomplete="list"
				aria-activedescendant={palette.highlightedSnippet
					? palette.optionIdFor(palette.highlightedSnippet.key)
					: undefined}
				oninput={() => palette.resetHighlight()}
				onkeydown={(event) => palette.handleSearchKeyDown(event)}
			/>
		</div>

		{#if scripts?.chosen?.length}
			<div class="shrink-0 border-b border-border pb-3">
				<AttachedPreambleChips
					label={m.script_permissions_group_this_chat()}
					preambles={scripts.chosen}
					disabled={scripts.removalDisabled}
					onRemove={(id) => scripts.onRemove?.(id)}
				/>
			</div>
		{/if}

		<div id={listId} role="listbox" class="min-h-0 flex-1 overflow-y-auto p-2">
			{#if catalogsLoading}
				<p class="px-3 py-8 text-center text-sm text-muted-foreground">{m.snippets_loading()}</p>
			{:else if catalogsFailed}
				<div class="flex flex-col items-center gap-3 px-3 py-8 text-center">
					<p class="text-sm text-destructive">{m.snippets_catalog_load_error()}</p>
					<button
						type="button"
						onclick={retryLoad}
						class="rounded-md border border-border px-3 py-1.5 text-sm hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
					>
						<RefreshCw class="mr-2 inline size-4" />
						{m.snippets_retry()}
					</button>
				</div>
			{:else if palette.filteredSnippets.length === 0}
				<p class="px-3 py-8 text-center text-sm text-muted-foreground">
					{scripts?.loading ? m.snippets_loading() : scripts?.error ?? (palette.query.trim() ? m.snippets_search_empty() : m.snippets_empty())}
				</p>
			{:else}
				<div class="space-y-1">
					{#each palette.filteredSnippets as snippet (snippet.key)}
						<svelte:boundary>
							<!-- The combobox keeps focus in the search input and selects options through aria-activedescendant. Covered by __tests__/ComposerSnippetPalette.test.ts. -->
							<!-- eslint-disable-next-line svelte/no-unused-svelte-ignore -- The ESLint rule misses the compiler warnings reported by svelte-check for this option. -->
							<!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_interactive_supports_focus, a11y_click_events_have_key_events -->
							<div
								data-slot="composer-snippet-option"
								id={palette.optionIdFor(snippet.key)}
								role="option"
								aria-selected={snippet.key === palette.highlightedSnippet?.key}
								aria-disabled={!palette.contextAvailable}
								onclick={() => palette.selectSnippet(snippet)}
								onpointermove={(event) => {
									if (event.pointerType === 'mouse') palette.highlight(snippet.key);
								}}
								class="flex min-h-14 w-full items-start gap-3 rounded-md px-3 py-2 {snippet.key ===
								palette.highlightedSnippet?.key
									? 'bg-muted'
									: ''} {palette.contextAvailable ? 'cursor-pointer' : 'cursor-not-allowed'}"
							>
								<PreambleKindIcon
									id={snippet.id}
									script={snippet.source === 'script'}
									class="mt-0.5 size-4 shrink-0 text-muted-foreground"
								/>
								<span class="min-w-0 flex-1">
									<span class="flex flex-wrap items-center gap-2">
										<span class="truncate text-sm font-medium">{snippet.shortName}</span>
										{#if snippet.source === 'preamble' || snippet.source === 'script'}
											<span
												class={[
													'shrink-0 rounded border px-1.5 text-[10px]',
													snippet.source === 'script'
														? SCRIPT_TAG_CLASSES
														: TEXT_PREAMBLE_TAG_CLASSES,
												]}
											>
												{snippet.source === 'script'
													? m.snippets_script_badge()
													: m.snippets_preamble_badge()}
											</span>
										{/if}
										{#if snippet.source === 'snippet' && snippetTemplateUsesArguments(snippet.body)}
											<span
												class="shrink-0 rounded border border-border bg-background px-1 font-mono text-[10px] text-muted-foreground"
												aria-label={m.snippets_token_arguments_label({
													token: SNIPPET_ARGUMENTS_TOKEN,
												})}
											>
												{SNIPPET_ARGUMENTS_TOKEN}
											</span>
										{/if}
										{#if snippet.source === 'snippet' && snippetTemplateUsesProjectPath(snippet.body)}
											<span
												class="shrink-0 rounded border border-border bg-background px-1 font-mono text-[10px] text-muted-foreground"
												aria-label={m.snippets_token_project_path_label({
													token: SNIPPET_PROJECT_PATH_TOKEN,
												})}
											>
												{SNIPPET_PROJECT_PATH_TOKEN}
											</span>
										{/if}
										{#if snippet.source === 'snippet' && snippetTemplateUsesChatId(snippet.body)}
											<span
												class="shrink-0 rounded border border-border bg-background px-1 font-mono text-[10px] text-muted-foreground"
												aria-label={m.snippets_token_chat_id_label({
													token: SNIPPET_CHAT_ID_TOKEN,
												})}
											>
												{SNIPPET_CHAT_ID_TOKEN}
											</span>
										{/if}
									</span>
									<span class="block truncate text-xs text-muted-foreground">
										{selectableSnippetPreview(snippet)}
									</span>
								</span>
								{#if snippet.source === 'script' && scripts?.has(snippet.id)}
									<span class="sr-only">{m.snippets_script_added()}</span>
									<Check class="mt-0.5 size-4 shrink-0 text-primary" aria-hidden="true" />
								{/if}
							</div>
							{#snippet failed()}
								<div class="px-3 py-2 text-sm text-destructive">{m.snippets_load_error()}</div>
							{/snippet}
						</svelte:boundary>
					{/each}
				</div>
			{/if}
		</div>

		{#if palette.highlightedSnippet && !mobileKeyboardVisible}
			<div class="snippet-template-preview-shell shrink-0 border-t border-border px-4 py-3">
				<!-- The overflow preview is keyboard-scrollable and exposes the complete template. Covered by __tests__/ComposerSnippetPalette.test.ts. -->
				<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
				<pre
					role="region"
					tabindex="0"
					aria-label={m.snippets_template_preview_label()}
					class="h-28 overflow-y-auto font-mono text-xs leading-4 whitespace-pre-wrap text-muted-foreground sm:h-40">{palette
						.highlightedSnippet.body}</pre>
			</div>
		{/if}

		{#if contextHint}
			<p class="shrink-0 border-t border-border px-5 py-2 text-xs text-muted-foreground">
				{contextHint}
			</p>
		{/if}

		<div class="shrink-0 space-y-2 border-t border-border p-3">
			<button
				type="button"
				onclick={() => palette.editSnippets()}
				class="flex h-10 w-full items-center justify-center gap-2 rounded-md border border-border bg-background text-sm font-medium hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
			>
				<Settings2 class="size-4" />
				{m.snippets_edit_all()}
			</button>
			{#if triggerHint}
				<p class="text-center text-xs text-muted-foreground">
					{m.snippets_palette_trigger_hint({ trigger: triggerHint })}
				</p>
			{/if}
		</div>
	</Dialog.Content>
</Dialog.Root>

<ComposerSnippetArgumentsDialog
	open={palette.argumentsDialogOpen}
	snippet={palette.argumentsSnippet}
	initialArguments={palette.argumentsDraft}
	selectInitialArguments={palette.argumentsDraftIsFreshDefault}
	{insertionError}
	onClose={() => palette.closeArguments()}
	onSubmit={(snippet, argumentsText) => palette.submitArguments(snippet, argumentsText)}
	onCancelled={() => palette.settleArgumentsCancel()}
	{onReturnFocus}
/>

<style>
	@media (max-height: 36rem) {
		.snippet-template-preview-shell {
			display: none;
		}
	}
</style>
