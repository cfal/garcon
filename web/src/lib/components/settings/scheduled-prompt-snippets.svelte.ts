import type { ScheduledSnippetExpansionContext } from '$shared/snippets';
import type { PaletteItem } from '$lib/snippets/selectable-snippet.js';
import { SnippetExpansionController } from '$lib/snippets/snippet-expansion-controller.svelte.js';
import {
	isPromptSelectionStale,
	tryExpandSelectablePromptLocally,
	type PreambleCatalogLookup,
} from '$lib/snippets/local-snippet-expansion.js';
import { SnippetPaletteTriggerState } from '$lib/chat/composer/snippet-palette-trigger-state.svelte.js';
import { findSnippetTrigger } from '$lib/chat/composer/snippet-trigger.js';
import type { SnippetInsertionResult } from '$lib/chat/composer/snippet-insertion.js';
import * as m from '$lib/paraglide/messages.js';

interface Options {
	readonly preambles: PreambleCatalogLookup & { refreshIfLoaded(): Promise<void> };
	get prompt(): string;
	get context(): ScheduledSnippetExpansionContext | null;
	get interactionKey(): string;
	onInsert(text: string, range: { from: number; to: number }): boolean;
	onPendingChange(pending: boolean): void;
}

export class ScheduledPromptSnippets {
	readonly palette = new SnippetPaletteTriggerState();
	readonly expansion = new SnippetExpansionController();
	error = $state<string | null>(null);
	#selection = { start: 0, end: 0 };

	constructor(private readonly options: Options) {}

	open(start: number, end: number): void {
		this.#selection = { start, end };
		this.error = null;
		this.palette.openFromMenu();
	}

	detectTrigger(caret: number, prefix: string, sourceText = this.options.prompt): void {
		if (this.expansion.pending) return;
		this.error = null;
		this.palette.updateDetectedTrigger(findSnippetTrigger(sourceText, caret, prefix), sourceText);
	}

	cancel(): void {
		this.palette.reset();
		this.cancelExpansion();
	}

	cancelExpansion(): void {
		this.expansion.cancel();
		this.error = null;
		this.options.onPendingChange(false);
	}

	async insert(item: PaletteItem, argumentsText: string): Promise<SnippetInsertionResult> {
		if (item.source !== 'prompt') return 'failed';
		if (this.expansion.pending) return 'failed';
		const key = this.options.interactionKey;
		const source = this.options.prompt;
		const range = this.palette.trigger ?? {
			start: this.#selection.start,
			end: this.#selection.end,
		};
		const argumentsInput = { type: 'value', value: argumentsText } as const;
		const insertExpanded = (expandedText: string): SnippetInsertionResult => {
			if (!this.options.onInsert(expandedText, { from: range.start, to: range.end }))
				return 'failed';
			this.palette.complete();
			return 'inserted';
		};
		this.error = null;
		let pendingNotified = false;
		try {
			if (isPromptSelectionStale(item, this.options.preambles)) {
				return this.#staleSelection();
			}
			const local = tryExpandSelectablePromptLocally(item, argumentsInput, {
				kind: 'scheduled',
			});
			if (local.kind === 'expanded') return insertExpanded(local.expandedText);
			if (local.kind === 'error') {
				this.error = local.message;
				return 'failed';
			}
			const context = this.options.context;
			if (!context) {
				this.error = m.chat_new_chat_errors_project_path_required();
				return 'failed';
			}
			pendingNotified = true;
			this.options.onPendingChange(true);
			const result = await this.expansion.run({
				id: item.id,
				arguments: argumentsInput,
				context,
			});
			if (result.kind === 'cancelled') return 'cancelled';
			if (key !== this.options.interactionKey || source !== this.options.prompt) return 'failed';
			if (isPromptSelectionStale(item, this.options.preambles, result.response)) {
				return this.#staleSelection();
			}
			const target = context.target;
			if (
				target.type === 'new-chat' &&
				(result.response.contextProjectPath !== target.projectPath ||
					result.response.contextExecutorId !== (target.executorId ?? 'local'))
			) {
				return 'failed';
			}
			pendingNotified = false;
			this.options.onPendingChange(false);
			return insertExpanded(result.response.expandedText);
		} catch (error) {
			if (key !== this.options.interactionKey) return 'failed';
			this.error = error instanceof Error ? error.message : String(error);
			return 'failed';
		} finally {
			if (pendingNotified && !this.expansion.pending) this.options.onPendingChange(false);
		}
	}

	async #staleSelection(): Promise<'failed'> {
		this.error = m.prompts_changed_before_insert();
		await this.options.preambles.refreshIfLoaded();
		return 'failed';
	}
}
