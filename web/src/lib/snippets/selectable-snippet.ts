import type { Preamble } from '$shared/preambles';
import {
	firstContentLine,
	hasInsertableContent,
	isScriptPreamble,
	scriptDescription,
} from '$lib/preambles/preamble-filter.js';

export interface PaletteItem {
	readonly source: 'prompt' | 'script';
	readonly key: string;
	readonly id: string;
	readonly alias: string;
	readonly shortName: string;
	readonly shortNameLower: string;
	readonly titleLower: string;
	readonly title: string;
	readonly body: string;
	readonly detail: string;
	readonly preamble: Preamble;
	readonly searchText: string;
}

function scopePaths(preamble: Preamble): string[] {
	return preamble.scope.type === 'project-paths'
		? preamble.scope.rules.map((rule) => rule.projectPath)
		: [];
}

export function paletteItemForPreamble(preamble: Preamble): PaletteItem {
	const script = isScriptPreamble(preamble);
	const alias = preamble.snippetShortName ?? '';
	const shortName = alias || preamble.title;
	const description = script ? scriptDescription(preamble.script ?? '') : '';
	const first = script ? description : firstContentLine(preamble.content);
	const detail = alias ? (first ? `${preamble.title} · ${first}` : preamble.title) : first;
	const searchParts = [
		preamble.title,
		alias,
		script ? description : preamble.content,
		...scopePaths(preamble),
	];
	if (script && preamble.content) searchParts.push(preamble.content);
	return {
		source: script ? 'script' : 'prompt',
		key: `${script ? 'script' : 'prompt'}:${preamble.id}`,
		id: preamble.id,
		alias,
		shortName,
		shortNameLower: shortName.toLowerCase(),
		titleLower: preamble.title.toLowerCase(),
		title: preamble.title,
		body: script ? description : preamble.content,
		detail,
		preamble,
		searchText: searchParts.filter(Boolean).join('\n').toLowerCase(),
	};
}

function compareDefault(left: PaletteItem, right: PaletteItem): number {
	return (
		Number(left.preamble.builtIn === true) - Number(right.preamble.builtIn === true) ||
		Number(!left.alias) - Number(!right.alias) ||
		left.shortName.localeCompare(right.shortName, 'en') ||
		left.key.localeCompare(right.key, 'en')
	);
}

export function catalogPaletteItems(
	preambles: readonly Preamble[],
	options: { readonly onlyPrompts?: boolean } = {},
): PaletteItem[] {
	return preambles
		.filter(
			(preamble) =>
				hasInsertableContent(preamble) && (!options.onlyPrompts || !isScriptPreamble(preamble)),
		)
		.map(paletteItemForPreamble)
		.sort(compareDefault);
}

function rank(item: PaletteItem, query: string): number {
	const name = item.shortNameLower;
	if (name === query) return 0;
	if (name.startsWith(query)) return 1;
	if (name.includes(query)) return 2;
	if (item.titleLower.includes(query)) return 3;
	return 4;
}

export function searchPaletteItems(
	items: readonly PaletteItem[],
	query: string,
): readonly PaletteItem[] {
	const q = query.trim().toLowerCase().replace(/^\//, '');
	if (!q) return items;
	return items
		.filter((item) => item.searchText.includes(q))
		.sort((left, right) => rank(left, q) - rank(right, q));
}
