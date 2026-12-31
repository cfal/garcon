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
}

export type PaletteItem = SelectableSnippet | SelectableScript;

export function scriptName(title: string): string {
	return title.replace(/^script:\s*/i, '');
}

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
			shortName: scriptName(preamble.title),
			body: /^[ \t]*description="([^"\n]+)"/m.exec(preamble.script ?? '')?.[1] ?? preamble.title,
		}));
}

export function findScript(scripts: readonly SelectableScript[], name: string): SelectableScript | undefined {
	const wanted = name.toLowerCase();
	const matches = scripts.filter(({ shortName }) =>
		[wanted, `garcon-${wanted}`].includes(shortName.toLowerCase()),
	);
	return matches.length === 1 ? matches[0] : undefined;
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
	if (!preamble.content || preamble.snippetShortName === undefined) return null;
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

export function selectableSnippets(
	snippets: readonly Snippet[],
	preambles: readonly Preamble[],
): SelectableSnippet[] {
	const items: SelectableSnippet[] = snippets.map(snippetToSelectable);
	for (const preamble of preambles) {
		const item = preambleToSelectable(preamble);
		if (item) items.push(item);
	}
	return items.sort(
		(left, right) =>
			compareSnippetShortNames(left.shortName, right.shortName) ||
			left.key.localeCompare(right.key, 'en'),
	);
}

export function selectableSnippetPreview(item: PaletteItem): string {
	return snippetPreview({ template: item.body });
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
