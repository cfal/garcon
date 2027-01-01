import type { Preamble, ExpandPreambleResponse } from '$shared/preambles';
import {
	expandScheduledSnippetTemplate,
	expandSnippetTemplate,
	ScheduledSnippetBoundaryError,
	SnippetExpansionError,
} from '$shared/snippet-template';
import {
	SNIPPET_ARGUMENTS_MAX_LENGTH,
	SNIPPET_EXPANDED_MAX_LENGTH,
	SNIPPET_TEMPLATE_VARIABLES,
	snippetTemplateUsesArguments,
} from '$shared/snippets';
import { matchTemplateTokens, TemplateExpansionTooLongError } from '$shared/template-tokens';
import { type PaletteItem } from '$lib/snippets/selectable-snippet.js';
import type { SnippetArgumentsInput } from '$shared/snippets';
import * as m from '$lib/paraglide/messages.js';

export type LocalSnippetExpansionMode =
	| { readonly kind: 'immediate'; getChatId(): string }
	| { readonly kind: 'scheduled' };

export type LocalSnippetExpansionResult =
	| { readonly kind: 'expanded'; readonly expandedText: string }
	| { readonly kind: 'error'; readonly message: string }
	| { readonly kind: 'fallback' };

export interface PreambleCatalogLookup {
	readonly hasLoaded: boolean;
	readonly preambles: readonly Preamble[];
	readonly textErrors?: Readonly<Record<string, string>>;
	readonly scriptErrors?: Readonly<Record<string, string>>;
}

function sameTimestamp(left: string, right: string): boolean {
	const a = Date.parse(left);
	const b = Date.parse(right);
	if (!Number.isNaN(a) && !Number.isNaN(b)) return a === b;
	return left === right;
}

export function isPromptSelectionStale(
	item: PaletteItem,
	catalog: PreambleCatalogLookup,
	response?: Pick<ExpandPreambleResponse, 'sourceId' | 'sourceUpdatedAt'>,
): boolean {
	if (
		response &&
		(response.sourceId !== item.id || !sameTimestamp(response.sourceUpdatedAt, item.updatedAt))
	) {
		return true;
	}
	if (!catalog.hasLoaded) return true;
	const current = catalog.preambles.find((entry) => entry.id === item.id);
	return !current || current.updatedAt !== item.updatedAt;
}

function collectActiveVariables<Variable extends string>(
	template: string,
	allowedVariables: readonly Variable[],
): Set<Variable> {
	const active = new Set<Variable>();
	for (const match of matchTemplateTokens(template, allowedVariables)) {
		if (!match.escaped) active.add(match.variable);
	}
	return active;
}

export function promptTemplate(content: string, words: string): string {
	return words.trim() && !snippetTemplateUsesArguments(content)
		? `${content}\n\n{{arguments}}`
		: content;
}

export function tryExpandSelectablePromptLocally(
	item: PaletteItem,
	argumentsInput: SnippetArgumentsInput,
	mode: LocalSnippetExpansionMode,
): LocalSnippetExpansionResult {
	if (item.source !== 'prompt') return { kind: 'fallback' };
	if (
		argumentsInput.type === 'value' &&
		argumentsInput.value.length > SNIPPET_ARGUMENTS_MAX_LENGTH
	) {
		return { kind: 'error', message: m.prompts_arguments_too_long() };
	}
	const template = promptTemplate(
		item.preamble.content,
		argumentsInput.type === 'value' ? argumentsInput.value : '',
	);
	const active = collectActiveVariables(template, SNIPPET_TEMPLATE_VARIABLES);
	if (active.has('project_path')) return { kind: 'fallback' };
	if (
		mode.kind === 'immediate' &&
		(active.has('current_date') || active.has('current_date_local'))
	) {
		return { kind: 'fallback' };
	}
	const argumentValue =
		argumentsInput.type === 'default' ? item.defaultArguments : argumentsInput.value;
	try {
		const expandedText =
			mode.kind === 'scheduled'
				? expandScheduledSnippetTemplate(template, { arguments: argumentValue, projectPath: '' })
				: expandSnippetTemplate(template, {
						arguments: argumentValue,
						projectPath: '',
						context: {
							chat_id: active.has('chat_id') ? mode.getChatId() : '',
							current_date: '',
							current_date_local: '',
						},
					});
		if (expandedText.length > SNIPPET_EXPANDED_MAX_LENGTH) {
			return { kind: 'error', message: m.prompts_expanded_too_long() };
		}
		return { kind: 'expanded', expandedText };
	} catch (error) {
		if (error instanceof SnippetExpansionError || error instanceof TemplateExpansionTooLongError) {
			return { kind: 'error', message: m.prompts_expanded_too_long() };
		}
		if (error instanceof ScheduledSnippetBoundaryError) {
			return { kind: 'error', message: m.prompts_template_boundary() };
		}
		throw error;
	}
}
