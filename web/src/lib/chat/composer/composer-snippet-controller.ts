import { ApiError } from '$lib/api/client.js';
import type { SnippetCommandParseResult } from '$lib/chat/composer/slash-commands.js';
import type { SnippetInsertionResult } from '$lib/chat/composer/snippet-insertion.js';
import type { SnippetPaletteTriggerState } from '$lib/chat/composer/snippet-palette-trigger-state.svelte.js';
import { applySnippetTriggerReplacement } from '$lib/chat/composer/snippet-trigger.js';
import {
	findLoadedSelectableSnippetByShortName,
	hasLoadedShortNameConflict,
	staleSelectionRefreshSources,
	tryExpandSelectableSnippetLocally,
	type LocalSnippetExpansionResult,
	type PreambleCatalogLookup,
	type SnippetCatalogLookup,
} from '$lib/snippets/local-snippet-expansion.js';
import {
	findScript,
	scriptName,
	type SelectableScript,
	type SelectableSnippet,
} from '$lib/snippets/selectable-snippet.js';
import {
	SnippetExpansionController,
	snippetErrorDetail,
} from '$lib/snippets/snippet-expansion-controller.svelte.js';
import type { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import * as m from '$lib/paraglide/messages.js';
import {
	SNIPPET_SHORT_NAME_PATTERN,
	snippetTemplateUsesArguments,
	type ExpandSnippetResponse,
	type SnippetArgumentsInput,
	type SnippetExpansionContext,
} from '$shared/snippets';

interface RefreshableCatalog {
	loadInBackground(): Promise<void>;
	refreshIfLoaded(): Promise<void>;
}

export type SnippetCommand = Extract<SnippetCommandParseResult, { kind: 'valid' }>;

export interface ScriptCommandContext {
	readonly palette: SnippetPaletteTriggerState;
	readonly prepare?: (current: () => boolean) => Promise<boolean>;
	readonly scripts: () => readonly SelectableScript[];
	readonly add: (script: SelectableScript) => void;
}

interface ComposerSnippetServerContext<Prepared> {
	readonly requestContext: SnippetExpansionContext;
	readonly prepared: Prepared;
}

export interface ComposerSnippetControllerOptions<Prepared> {
	readonly snippets: SnippetCatalogLookup & RefreshableCatalog;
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
		response: Pick<ExpandSnippetResponse, 'contextExecutorId' | 'contextProjectPath'>,
	) => boolean;
	readonly beforeExpand?: () => void;
	readonly onMissingProjectPath?: () => void;
	readonly onExpanded: (text: string, caret: number) => Promise<void> | void;
	readonly onSettled: () => Promise<void> | void;
}

type SnippetInvocation =
	| {
			readonly kind: 'palette';
			readonly snippet: SelectableSnippet;
			readonly argumentsInput: SnippetArgumentsInput;
			readonly range: { start: number; end: number };
	  }
	| {
			readonly kind: 'slash';
			readonly shortName: string;
			readonly argumentsInput: SnippetArgumentsInput;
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

	async insertFromPalette(
		palette: Pick<SnippetPaletteTriggerState, 'trigger' | 'complete' | 'dismiss'>,
		snippet: SelectableSnippet,
		argumentsText: string,
	): Promise<SnippetInsertionResult> {
		const selection = this.options.getSelection();
		if (this.options.isTransformPending() || !selection) {
			palette.dismiss();
			return 'cancelled';
		}
		const range = palette.trigger ?? { start: selection.start, end: selection.end };
		const result = await this.#execute({
			kind: 'palette',
			snippet,
			argumentsInput: { type: 'value', value: argumentsText },
			range,
		});
		if (result === 'inserted') palette.complete();
		else if (
			result !== 'failed' ||
			snippet.source !== 'snippet' ||
			!snippetTemplateUsesArguments(snippet.body)
		) {
			palette.dismiss();
		}
		return result;
	}

	cancelRequest(): void {
		if (this.#expansion.pendingShortName) this.cancel();
	}

	removeTrigger(palette: Pick<SnippetPaletteTriggerState, 'trigger' | 'complete'>): boolean {
		if (!palette.trigger) return false;
		const { text, caret } = applySnippetTriggerReplacement(
			this.options.getText(),
			palette.trigger,
			'',
		);
		palette.complete();
		void this.options.onExpanded(text, caret);
		return true;
	}

	async expandInvocation(command: SnippetCommand, scripts?: ScriptCommandContext): Promise<void> {
		if (!this.options.isConversationInput() || this.options.isTransformPending()) return;
		if (scripts) {
			const current = this.#expansion.beginLookup();
			try {
				if ((await this.#runScript(command, scripts, current)) || !current()) return;
			} finally {
				if (current()) this.cancel();
			}
		}
		if (!SNIPPET_SHORT_NAME_PATTERN.test(command.shortName)) {
			this.options.notifications.error(m.snippets_command_name_invalid());
			return;
		}
		await this.#execute({
			kind: 'slash',
			shortName: command.shortName,
			argumentsInput: command.arguments,
		});
	}

	async #runScript(
		{ shortName, arguments: rest }: SnippetCommand,
		{ palette, prepare, scripts, add }: ScriptCommandContext,
		current: () => boolean,
	): Promise<boolean> {
		const { snippets, preambles, getText, onExpanded } = this.options;
		const text = getText();
		const stale = () => !current() || getText() !== text;
		const query = shortName.toLowerCase();
		const matches = (name: string) => name.toLowerCase().includes(query);
		await preambles.loadInBackground();
		if (stale()) return true;
		if (!preambles.preambles.some((item) => item.script && matches(scriptName(item.title)))) return false;
		if (SNIPPET_SHORT_NAME_PATTERN.test(shortName)) {
			await snippets.loadInBackground();
			if (stale()) return true;
			if (!snippets.hasLoaded || findLoadedSelectableSnippetByShortName(shortName, this.options)) return false;
		}
		if ((prepare && !(await prepare(current))) || stale()) return true;
		const items = scripts();
		if (!items.some((item) => matches(item.shortName))) return false;
		const words = rest.type === 'value' ? rest.value : '';
		const fullTitle = words && findScript(items, `${shortName} ${words}`);
		const script = fullTitle || findScript(items, shortName);
		if (script) {
			add(script);
			const remaining = fullTitle ? '' : words;
			void onExpanded(remaining, remaining.length);
			return true;
		}
		const end = /^\/\S+\s+(?:script:\s*)?\S+/i.exec(text)?.[0].length ?? text.length;
		palette.reset();
		palette.updateDetectedTrigger({ start: 0, end, query: shortName }, text);
		return true;
	}

	async #execute(invocation: SnippetInvocation): Promise<SnippetInsertionResult> {
		const sourceExecutionKey = this.options.getExecutionKey();
		const sourceText = this.options.getText();
		this.options.beforeExpand?.();
		try {
			if (!this.options.hasProjectPath() && this.options.onMissingProjectPath) {
				this.options.onMissingProjectPath();
				if (invocation.kind === 'palette') await this.options.onSettled();
				return 'cancelled';
			}
			if (invocation.kind === 'palette') {
				const staleSources = staleSelectionRefreshSources(invocation.snippet, this.options);
				if (staleSources) return await this.#cancelStaleSelection(staleSources);
			}
			const local = this.#resolveLocalExpansion(invocation);
			if (local?.kind === 'expanded') {
				await this.#applyExpanded(invocation, sourceText, local.expandedText);
				return 'inserted';
			}
			if (local?.kind === 'error') {
				await this.#notifyAndSettle(m.snippets_expand_error({ detail: local.message }));
				return 'failed';
			}
			if (
				invocation.kind === 'slash' &&
				hasLoadedShortNameConflict(invocation.shortName, this.options)
			) {
				this.#refreshSources(['snippet', 'preamble']);
			}
			const { requestContext, prepared } = this.options.buildServerContext();
			const shortName =
				invocation.kind === 'palette' ? invocation.snippet.shortName : invocation.shortName;
			const result = await this.#expansion.run({
				shortName,
				arguments: invocation.argumentsInput,
				context: requestContext,
			});
			if (result.kind !== 'expanded') return 'cancelled';
			if (invocation.kind === 'palette') {
				const staleSources = staleSelectionRefreshSources(
					invocation.snippet,
					this.options,
					result.response,
				);
				if (staleSources) return await this.#cancelStaleSelection(staleSources);
			}
			if (
				(invocation.kind === 'slash' && !this.options.isConversationInput()) ||
				this.options.getExecutionKey() !== sourceExecutionKey ||
				!this.options.matchesServerContext(prepared, result.response) ||
				this.options.getText() !== sourceText
			) {
				return 'cancelled';
			}
			await this.#applyExpanded(invocation, sourceText, result.response.expandedText);
			return 'inserted';
		} catch (error) {
			if (error instanceof ApiError && error.status === 404) {
				this.#refreshSources(['snippet', 'preamble']);
			}
			await this.#notifyAndSettle(
				m.snippets_expand_error({ detail: snippetErrorDetail(error) }),
			);
			return 'failed';
		}
	}

	#resolveLocalExpansion(invocation: SnippetInvocation): LocalSnippetExpansionResult | null {
		if (!this.options.hasProjectPath()) return null;
		const localItem =
			invocation.kind === 'palette'
				? invocation.snippet
				: findLoadedSelectableSnippetByShortName(invocation.shortName, this.options);
		if (!localItem) return null;
		return tryExpandSelectableSnippetLocally(localItem, invocation.argumentsInput, {
			kind: 'immediate',
			getChatId: () => this.options.getLocalChatId(),
		});
	}

	#applyExpanded(
		invocation: SnippetInvocation,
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

	#refreshSources(sources: readonly SelectableSnippet['source'][]): void {
		for (const source of sources) {
			const catalog = source === 'snippet' ? this.options.snippets : this.options.preambles;
			void catalog.refreshIfLoaded();
		}
	}

	async #notifyAndSettle(message: string): Promise<void> {
		this.options.notifications.error(message);
		await this.options.onSettled();
	}

	async #cancelStaleSelection(
		sources: readonly SelectableSnippet['source'][],
	): Promise<'cancelled'> {
		this.#refreshSources(sources);
		await this.#notifyAndSettle(m.snippets_changed_before_expansion());
		return 'cancelled';
	}
}
