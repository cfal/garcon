import { flushSync, tick } from 'svelte';
import type {
	SnippetInsertionHandler,
	SnippetInsertionResult,
} from '$lib/chat/composer/snippet-insertion.js';
import { searchPaletteItems, type PaletteItem } from '$lib/snippets/selectable-snippet.js';
import { promptTemplate } from '$lib/snippets/local-snippet-expansion.js';
import { expandTemplate, TemplateExpansionTooLongError } from '$shared/template-tokens';
import { SNIPPET_EXPANDED_MAX_LENGTH, snippetTemplateUsesArguments } from '$shared/snippets';
import * as m from '$lib/paraglide/messages.js';

interface ComposerSnippetPaletteStateOptions {
	get items(): readonly PaletteItem[];
	get interactionKey(): string;
	readonly words?: string;
	onOpenChange(open: boolean): void;
	onInsert: SnippetInsertionHandler;
	onAttach(item: PaletteItem): void;
	onCancelled?: () => void;
	onReturnFocus(): void;
	onOpenLibrary(): void;
	onEditItem(item: PaletteItem): void;
	onThisChat?: (() => void) | undefined;
}

export class ComposerSnippetPaletteState {
	readonly #options: ComposerSnippetPaletteStateOptions;
	readonly #uid: string;
	#wasOpen = false;
	#previousInteractionKey: string | null = null;
	#suppressCancelOnClose = false;

	query = $state('');
	highlightedItemKey = $state<string | null>(null);
	argumentsItem = $state<PaletteItem | null>(null);
	argumentsDraft = $state('');
	#submission = $state<symbol>();
	readonly argumentsSubmitting = $derived(this.#submission !== undefined);

	#filteredItems = $derived.by(() => searchPaletteItems(this.#options.items, this.query));

	#highlightedIndex = $derived.by(() => {
		const selectedIndex = this.#filteredItems.findIndex(
			(item) => item.key === this.highlightedItemKey,
		);
		return selectedIndex >= 0 ? selectedIndex : this.#filteredItems.length > 0 ? 0 : -1;
	});

	#highlightedItem = $derived(
		this.#highlightedIndex >= 0 ? (this.#filteredItems[this.#highlightedIndex] ?? null) : null,
	);

	constructor(uid: string, options: ComposerSnippetPaletteStateOptions) {
		this.#uid = uid;
		this.#options = options;
	}

	get filteredItems(): readonly PaletteItem[] {
		return this.#filteredItems;
	}

	get highlightedItem(): PaletteItem | null {
		return this.#highlightedItem;
	}

	get argumentsDialogOpen(): boolean {
		return this.argumentsItem !== null;
	}

	get argumentsPreview(): string {
		if (!this.argumentsItem) return '';
		try {
			return expandTemplate(
				promptTemplate(this.argumentsItem.preamble.content, this.argumentsDraft),
				['arguments'],
				{ arguments: this.argumentsDraft },
				SNIPPET_EXPANDED_MAX_LENGTH,
			);
		} catch (error) {
			if (error instanceof TemplateExpansionTooLongError) return m.prompts_expanded_too_long();
			throw error;
		}
	}

	syncOpen(open: boolean, initialQuery: string): void {
		if (open === this.#wasOpen) return;
		this.closeArguments();
		this.query = open ? initialQuery : '';
		this.highlightedItemKey = null;
		if (open) this.#suppressCancelOnClose = false;
		this.#wasOpen = open;
	}

	syncInteractionKey(interactionKey: string, open: boolean): void {
		if (this.#previousInteractionKey === null) {
			this.#previousInteractionKey = interactionKey;
			return;
		}
		if (interactionKey === this.#previousInteractionKey) return;
		this.#previousInteractionKey = interactionKey;
		this.closeArguments();
		if (open) this.#options.onOpenChange(false);
	}

	resetHighlight(): void {
		this.highlightedItemKey = null;
	}

	highlight(itemKey: string): void {
		this.highlightedItemKey = itemKey;
	}

	optionIdFor(itemKey: string): string {
		return `${this.#uid}-option-${encodeURIComponent(itemKey)}`;
	}

	handleSearchKeyDown(event: KeyboardEvent): void {
		if (event.isComposing || event.keyCode === 229) return;
		if (event.key === 'ArrowDown') {
			event.preventDefault();
			this.#moveHighlight(this.#highlightedIndex + 1);
		} else if (event.key === 'ArrowUp') {
			event.preventDefault();
			this.#moveHighlight(this.#highlightedIndex - 1);
		} else if (event.key === 'Home') {
			event.preventDefault();
			this.#moveHighlight(0);
		} else if (event.key === 'End') {
			event.preventDefault();
			this.#moveHighlight(this.#filteredItems.length - 1);
		} else if (event.key === 'Enter') {
			event.preventDefault();
			if (this.#highlightedItem) this.selectItem(this.#highlightedItem);
		}
	}

	selectItem(item: PaletteItem): void {
		const words = this.#options.words ?? '';
		if (item.source === 'script') {
			this.#suppressCancelOnClose = true;
			this.#options.onAttach(item);
			flushSync(() => this.#options.onOpenChange(false));
			this.query = '';
			return;
		}
		if (snippetTemplateUsesArguments(item.preamble.content)) {
			this.argumentsItem = item;
			this.argumentsDraft = words || item.defaultArguments;
			return;
		}
		this.#closeSuppressed();
		queueMicrotask(() => void this.#settleInsertion(item, words));
	}

	closeArguments(): void {
		this.#submission = undefined;
		this.argumentsItem = null;
		this.argumentsDraft = '';
	}

	submitArguments(argumentsText: string): void {
		const item = this.argumentsItem;
		if (!item || this.argumentsSubmitting) return;
		void this.#submitArgumentsFor(item, argumentsText);
	}

	handlePaletteCloseAutoFocus(event: Event): void {
		event.preventDefault();
		this.#options.onReturnFocus();
		if (this.#suppressCancelOnClose) {
			this.#suppressCancelOnClose = false;
			return;
		}
		queueMicrotask(() => this.#options.onCancelled?.());
	}

	editHighlighted(): void {
		const item = this.highlightedItem;
		if (!item) return;
		this.editItem(item);
	}

	editItem(item: PaletteItem): void {
		this.#closeSuppressed();
		queueMicrotask(() => this.#options.onEditItem(item));
	}

	openLibrary(): void {
		this.#closeSuppressed();
		queueMicrotask(() => this.#options.onOpenLibrary());
	}

	openThisChat(): void {
		this.#closeSuppressed();
		queueMicrotask(() => this.#options.onThisChat?.());
	}

	#closeSuppressed(): void {
		this.#suppressCancelOnClose = true;
		flushSync(() => this.#options.onOpenChange(false));
	}

	#moveHighlight(nextIndex: number): void {
		if (this.#filteredItems.length === 0) return;
		const bounded = Math.max(0, Math.min(nextIndex, this.#filteredItems.length - 1));
		const item = this.#filteredItems[bounded];
		if (!item) return;
		this.highlightedItemKey = item.key;
		const optionId = this.optionIdFor(item.key);
		void tick().then(() => {
			document.getElementById(optionId)?.scrollIntoView({ block: 'nearest' });
		});
	}

	async #settleInsertion(
		item: PaletteItem,
		argumentsText: string,
	): Promise<SnippetInsertionResult> {
		return this.#options.onInsert(item, argumentsText);
	}

	async #submitArgumentsFor(item: PaletteItem, argumentsText: string): Promise<void> {
		const attempt = Symbol();
		this.#submission = attempt;
		const interactionAtInsert = this.#options.interactionKey;
		try {
			const result = await this.#options.onInsert(item, argumentsText);
			if (attempt !== this.#submission || this.#options.interactionKey !== interactionAtInsert) {
				return;
			}
			if (result === 'failed') {
				const fresh = this.#options.items.find((entry) => entry.key === item.key);
				if (fresh) this.argumentsItem = fresh;
				return;
			}
			this.closeArguments();
			this.#closeSuppressed();
		} finally {
			if (attempt === this.#submission) this.#submission = undefined;
		}
	}
}
