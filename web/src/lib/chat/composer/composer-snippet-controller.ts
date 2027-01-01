import { ApiError } from '$lib/api/client.js';
import type { SnippetCommandParseResult } from '$lib/chat/composer/slash-commands.js';
import type { SnippetInsertionResult } from '$lib/chat/composer/snippet-insertion.js';
import type { SnippetPaletteTriggerState } from '$lib/chat/composer/snippet-palette-trigger-state.svelte.js';
import { applySnippetTriggerReplacement } from '$lib/chat/composer/snippet-trigger.js';
import {
	isPromptSelectionStale,
	tryExpandSelectablePromptLocally,
	type PreambleCatalogLookup,
} from '$lib/snippets/local-snippet-expansion.js';
import {
	paletteItemForPreamble,
	type PaletteItem,
} from '$lib/snippets/selectable-snippet.js';
import { hasInsertableContent, isScriptPreamble } from '$lib/preambles/preamble-filter.js';
import {
	SnippetExpansionController,
	snippetErrorDetail,
} from '$lib/snippets/snippet-expansion-controller.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import type { ExpandPreambleResponse, PreambleExpansionContext } from '$shared/preambles';
import { isSnippetShortName, type SnippetArgumentsInput } from '$shared/snippets';

interface RefreshableCatalog {
	loadInBackground(): Promise<void>;
	refreshIfLoaded(): Promise<void>;
}

export type SnippetCommand = Extract<SnippetCommandParseResult, { kind: 'valid' }>;

interface InvocationTarget {
	readonly palette: SnippetPaletteTriggerState;
	readonly attachScript?: (script: PaletteItem) => void;
}

interface ComposerSnippetServerContext<Prepared> {
	readonly requestContext: PreambleExpansionContext;
	readonly prepared: Prepared;
}

export interface ComposerSnippetControllerOptions<Prepared> {
	readonly preambles: PreambleCatalogLookup & RefreshableCatalog;
	readonly notifications: Pick<NotificationsStore, 'error'>;
	readonly getExecutionKey: () => string;
	readonly isConversationInput: () => boolean;
	readonly isTransformPending: () => boolean;
	readonly getText: () => string;
	readonly getSelection: () => { start: number; end: number } | null;
	readonly hasProjectPath: () => boolean;
	readonly getLocalChatId: () => string;
	readonly buildServerContext: () => ComposerSnippetServerContext<Prepared>;
	readonly matchesServerContext: (
		prepared: Prepared,
		response: Pick<ExpandPreambleResponse, 'contextExecutorId' | 'contextProjectPath'>,
	) => boolean;
	readonly beforeExpand?: () => void;
	readonly onMissingProjectPath?: () => void;
	readonly onExpanded: (text: string, caret: number) => Promise<void> | void;
	readonly onSettled: () => Promise<void> | void;
}

type PromptInvocation =
	| {
			readonly kind: 'palette';
			readonly id: string;
			readonly item: PaletteItem;
			readonly argumentsInput: SnippetArgumentsInput;
			readonly range: { start: number; end: number };
	  }
	| {
			readonly kind: 'slash';
			readonly id: string;
			readonly item: PaletteItem | null;
			readonly argumentsInput: SnippetArgumentsInput;
			readonly onNotFound: () => void;
	  };

export class ComposerSnippetController<Prepared> {
	readonly #expansion = new SnippetExpansionController();

	constructor(private readonly options: ComposerSnippetControllerOptions<Prepared>) {}

	get pending(): boolean {
		return this.#expansion.pending;
	}

	cancel(): void {
		this.#expansion.cancel();
	}

	cancelRequest(): void {
		if (this.#expansion.pendingId) this.cancel();
	}

	async insertFromPalette(
		palette: Pick<SnippetPaletteTriggerState, 'trigger'>,
		item: PaletteItem,
		argumentsText: string,
	): Promise<SnippetInsertionResult> {
		if (item.source !== 'prompt') return 'failed';
		const selection = this.options.getSelection();
		if (this.options.isTransformPending() || !selection) return 'failed';
		const range = palette.trigger ?? { start: selection.start, end: selection.end };
		return this.#executePrompt({
			kind: 'palette',
			id: item.id,
			item,
			argumentsInput: { type: 'value', value: argumentsText },
			range,
		});
	}

	removeTrigger(palette: Pick<SnippetPaletteTriggerState, 'trigger' | 'complete'>): boolean {
		if (!palette.trigger) return false;
		const { text, caret } = applySnippetTriggerReplacement(
			this.options.getText(),
			palette.trigger,
			palette.trigger.words ?? '',
		);
		palette.complete();
		void this.options.onExpanded(text, caret);
		return true;
	}

	async expandInvocation(command: SnippetCommand, target: InvocationTarget): Promise<void> {
		if (
			!this.options.isConversationInput() ||
			this.options.isTransformPending() ||
			this.#expansion.pending
		)
			return;
		const sourceText = this.options.getText();
		const current = this.#expansion.beginLookup();
		try {
			await this.options.preambles.loadInBackground();
			if (!current()) return;
		} finally {
			if (current()) this.#expansion.cancel();
		}
		if (this.options.getText() !== sourceText || !this.options.isConversationInput()) return;

		const alias = command.shortName.toLowerCase();
		const words = command.arguments.type === 'value' ? command.arguments.value : '';
		const openSearch = () => {
			target.palette.reset();
			target.palette.updateDetectedTrigger(
				{ start: 0, end: sourceText.length, query: command.shortName, words },
				sourceText,
			);
		};
		if (!isSnippetShortName(alias)) {
			openSearch();
			return;
		}
		const entry = this.options.preambles.preambles.find((item) => item.snippetShortName === alias);
		if (entry && !hasInsertableContent(entry)) {
			const detail =
				this.options.preambles.textErrors?.[entry.id] ??
				this.options.preambles.scriptErrors?.[entry.id] ??
				m.preamble_selection_status_missing();
			await this.#notifyAndSettle(detail);
			return;
		}
		if (entry && isScriptPreamble(entry)) {
			if (!target.attachScript) {
				openSearch();
				return;
			}
			target.attachScript(paletteItemForPreamble(entry));
			const remaining = command.arguments.type === 'value' ? command.arguments.value : '';
			await this.options.onExpanded(remaining, remaining.length);
			return;
		}
		await this.#executePrompt({
			kind: 'slash',
			id: entry ? entry.id : alias,
			item: entry ? paletteItemForPreamble(entry) : null,
			argumentsInput: command.arguments,
			onNotFound: openSearch,
		});
	}

	async #executePrompt(invocation: PromptInvocation): Promise<SnippetInsertionResult> {
		const sourceExecutionKey = this.options.getExecutionKey();
		const sourceText = this.options.getText();
		this.options.beforeExpand?.();
		try {
			if (
				invocation.kind === 'palette' &&
				isPromptSelectionStale(invocation.item, this.options.preambles)
			) {
				return await this.#staleSelection();
			}
			if (invocation.item) {
				const local = tryExpandSelectablePromptLocally(invocation.item, invocation.argumentsInput, {
					kind: 'immediate',
					getChatId: () => this.options.getLocalChatId(),
				});
				if (local?.kind === 'expanded') {
					await this.#applyExpanded(invocation, sourceText, local.expandedText);
					return 'inserted';
				}
				if (local?.kind === 'error') {
					await this.#notifyAndSettle(local.message);
					return 'failed';
				}
			}
			if (!this.options.hasProjectPath()) {
				if (invocation.kind === 'slash' && !invocation.item) invocation.onNotFound();
				else this.options.onMissingProjectPath?.();
				await this.options.onSettled();
				return 'failed';
			}
			const { requestContext, prepared } = this.options.buildServerContext();
			const result = await this.#expansion.run({
				id: invocation.id,
				arguments: invocation.argumentsInput,
				context: requestContext,
			});
			if (result.kind === 'cancelled') return 'cancelled';
			if (
				invocation.item &&
				(this.options.preambles.hasLoaded
					? isPromptSelectionStale(invocation.item, this.options.preambles, result.response)
					: result.response.sourceId !== invocation.item.id)
			) {
				return await this.#staleSelection();
			}
			if (
				(invocation.kind === 'slash' && !this.options.isConversationInput()) ||
				this.options.getExecutionKey() !== sourceExecutionKey ||
				!this.options.matchesServerContext(prepared, result.response) ||
				this.options.getText() !== sourceText
			) {
				return 'failed';
			}
			await this.#applyExpanded(invocation, sourceText, result.response.expandedText);
			return 'inserted';
		} catch (error) {
			if (error instanceof ApiError && error.status === 404) {
				void this.options.preambles.refreshIfLoaded();
				if (invocation.kind === 'slash') {
					invocation.onNotFound();
					return 'failed';
				}
			}
			await this.#notifyAndSettle(m.prompts_expand_error({ detail: snippetErrorDetail(error) }));
			return 'failed';
		}
	}

	#applyExpanded(
		invocation: PromptInvocation,
		sourceText: string,
		expandedText: string,
	): Promise<void> | void {
		if (invocation.kind === 'palette') {
			const replacement = applySnippetTriggerReplacement(
				sourceText,
				invocation.range,
				expandedText,
			);
			return this.options.onExpanded(replacement.text, replacement.caret);
		}
		return this.options.onExpanded(expandedText, expandedText.length);
	}

	async #notifyAndSettle(message: string): Promise<void> {
		this.options.notifications.error(message);
		await this.options.onSettled();
	}

	async #staleSelection(): Promise<'failed'> {
		await Promise.all([
			this.options.preambles.refreshIfLoaded(),
			this.#notifyAndSettle(m.prompts_changed_before_insert()),
		]);
		return 'failed';
	}
}
