import type { ScheduledSnippetExpansionContext } from '$shared/snippets';
import type { SelectableSnippet } from '$lib/snippets/selectable-snippet.js';
import { SnippetExpansionController } from '$lib/snippets/snippet-expansion-controller.svelte.js';
import {
	staleSelectionRefreshSources,
	tryExpandSelectableSnippetLocally,
	type SnippetCatalogLookups,
} from '$lib/snippets/local-snippet-expansion.js';
import { SnippetPaletteTriggerState } from '$lib/chat/composer/snippet-palette-trigger-state.svelte.js';
import { findSnippetTrigger } from '$lib/chat/composer/snippet-trigger.js';
import type { SnippetInsertionResult } from '$lib/chat/composer/snippet-insertion.js';
import * as m from '$lib/paraglide/messages.js';

interface Options extends SnippetCatalogLookups {
	get prompt(): string;
	get context(): ScheduledSnippetExpansionContext | null;
	get interactionKey(): string;
	onInsert(text: string, range: { start: number; end: number }): boolean;
	onPendingChange(pending: boolean): void;
	onSourceChanged(source: SelectableSnippet['source']): void;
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
		this.expansion.cancel();
		this.palette.reset();
		this.error = null;
		this.options.onPendingChange(false);
	}

	async insert(snippet: SelectableSnippet, argumentsText: string): Promise<SnippetInsertionResult> {
		const context = this.options.context;
		if (!context || this.expansion.pending) return 'cancelled';
		const key = this.options.interactionKey;
		const source = this.options.prompt;
		const range = this.palette.trigger ?? this.#selection;
		const argumentsInput = { type: 'value', value: argumentsText } as const;
		const insertExpanded = (expandedText: string): SnippetInsertionResult => {
			if (!this.options.onInsert(expandedText, { start: range.start, end: range.end }))
				return 'cancelled';
			this.palette.complete();
			return 'inserted';
		};
		this.error = null;
		let pendingNotified = false;
		try {
			const preflightStale = staleSelectionRefreshSources(snippet, this.options);
			if (preflightStale) return this.#cancelStaleSelection(preflightStale);
			const local = tryExpandSelectableSnippetLocally(snippet, argumentsInput, {
				kind: 'scheduled',
			});
			if (local.kind === 'expanded') return insertExpanded(local.expandedText);
			if (local.kind === 'error') {
				this.error = local.message;
				return 'failed';
			}
			pendingNotified = true;
			this.options.onPendingChange(true);
			const result = await this.expansion.run({
				shortName: snippet.shortName,
				arguments: argumentsInput,
				context,
			});
			if (
				result.kind !== 'expanded' ||
				key !== this.options.interactionKey ||
				source !== this.options.prompt
			) {
				return 'cancelled';
			}
			const responseStale = staleSelectionRefreshSources(snippet, this.options, result.response);
			if (responseStale) return this.#cancelStaleSelection(responseStale);
			const target = context.target;
			if (
				target.type === 'new-chat' &&
				(result.response.contextProjectPath !== target.projectPath ||
					result.response.contextExecutorId !== (target.executorId ?? 'local'))
			) {
				return 'cancelled';
			}
			pendingNotified = false;
			this.options.onPendingChange(false);
			return insertExpanded(result.response.expandedText);
		} catch (error) {
			if (key !== this.options.interactionKey) return 'cancelled';
			this.error = error instanceof Error ? error.message : String(error);
			return 'failed';
		} finally {
			if (pendingNotified && !this.expansion.pending) this.options.onPendingChange(false);
		}
	}

	#cancelStaleSelection(sources: readonly SelectableSnippet['source'][]): 'cancelled' {
		this.error = m.snippets_changed_before_expansion();
		this.palette.dismiss();
		for (const source of sources) {
			this.options.onSourceChanged(source);
		}
		return 'cancelled';
	}
}
