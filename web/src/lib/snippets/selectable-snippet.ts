import type { Preamble } from '$shared/preambles';
import {
	compareSnippetShortNames,
	type ExpandSnippetResponse,
	type Snippet,
} from '$shared/snippets';
import { candidateUnavailableReason } from '$lib/preambles/selection-projection.js';
import { snippetPreview } from '$lib/snippets/snippet-presentation.js';

interface PaletteEntry {
	key: string;
	id: string;
	shortName: string;
	body: string;
}

export type SelectableSnippet = PaletteEntry & { updatedAt: string } & (
	| {source: 'snippet'; snippet: Snippet}
	| {source: 'preamble'; preamble: Preamble}
);

export interface SelectableScript extends PaletteEntry {
	source: 'script';
	title: string;
}

export type PaletteItem = SelectableSnippet | SelectableScript;

export function selectableScripts(
	preambles: readonly Preamble[],
	projectPath: string,
	executorId?: string | null,
): SelectableScript[] {
	return preambles
		.filter((entry) => entry.script && !candidateUnavailableReason(entry, projectPath, executorId))
		.map((preamble) => ({
			source: 'script',
			key: `script:${preamble.id}`,
			id: preamble.id,
			shortName: preamble.snippetShortName ?? preamble.title,
			title: preamble.title,
			body: /^[ \t]*description="([^"\n]+)"/m.exec(preamble.script ?? '')?.[1] ?? preamble.title,
		}));
}

export function snippetToSelectable(
	snippet: Snippet,
): Extract<SelectableSnippet, { source: 'snippet' }> {
	return {
		source: 'snippet',
		key: `snippet:${snippet.id}`,
		id: snippet.id,
		updatedAt: snippet.updatedAt,
		shortName: snippet.shortName,
		body: snippet.template,
		snippet,
	};
}

export function preambleToSelectable(
	preamble: Preamble,
): Extract<SelectableSnippet, { source: 'preamble' }> | null {
	if (preamble.script !== undefined || !preamble.content || preamble.snippetShortName === undefined) return null;
	return {
		source: 'preamble',
		key: `preamble:${preamble.id}`,
		id: preamble.id,
		updatedAt: preamble.updatedAt,
		shortName: preamble.snippetShortName,
		body: preamble.content,
		preamble,
	};
}

function unnamed(item: PaletteItem): boolean {
	return item.source === 'script' && item.shortName === item.title;
}

export function selectableSnippets(
	snippets: readonly Snippet[],
	preambles: readonly Preamble[],
	scripts: readonly SelectableScript[] = [],
): PaletteItem[] {
	const items: PaletteItem[] = [...snippets.map(snippetToSelectable), ...scripts];
	for (const preamble of preambles) {
		const item = preambleToSelectable(preamble);
		if (item) items.push(item);
	}
	return items.sort(
		(left, right) =>
			compareSnippetShortNames(left.shortName, right.shortName) ||
			Number(unnamed(left)) - Number(unnamed(right)) ||
			left.key.localeCompare(right.key, 'en'),
	);
}

export function paletteItemDetail(item: PaletteItem): string {
	if (item.source !== 'script' || unnamed(item)) return snippetPreview({ template: item.body });
	return item.body === item.title ? item.title : `${item.title} · ${item.body}`;
}

function matchesSelectableSnippetExpansion(
	item: SelectableSnippet,
	response: Pick<ExpandSnippetResponse, 'source' | 'sourceId' | 'sourceUpdatedAt'>,
): boolean {
	return (
		response.source === item.source &&
		response.sourceId === item.id &&
		response.sourceUpdatedAt === item.updatedAt
	);
}

export function mismatchedSnippetSources(
	item: SelectableSnippet,
	response: Pick<ExpandSnippetResponse, 'source' | 'sourceId' | 'sourceUpdatedAt'>,
): SelectableSnippet['source'][] {
	if (matchesSelectableSnippetExpansion(item, response)) return [];
	return response.source === item.source ? [item.source] : [item.source, response.source];
}
