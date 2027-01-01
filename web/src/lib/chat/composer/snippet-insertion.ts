import type { PaletteItem } from '$lib/snippets/selectable-snippet.js';

export type SnippetInsertionResult = 'inserted' | 'cancelled' | 'failed';

export type SnippetInsertionHandler = (
	item: PaletteItem,
	argumentsText: string,
) => SnippetInsertionResult | Promise<SnippetInsertionResult>;
