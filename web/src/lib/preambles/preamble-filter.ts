import type { Preamble } from '$shared/preambles';

export function matchesPreambleFilter(preamble: Preamble, query: string): boolean {
	const needle = query.trim().toLowerCase();
	if (!needle) return true;
	const paths = preamble.scope.type === 'project-paths'
		? preamble.scope.rules.map((rule) => rule.projectPath)
		: [];
	return [preamble.title, preamble.snippetShortName ?? '', preamble.content, ...paths]
		.some((value) => value.toLowerCase().includes(needle));
}

export function filterPreambles(
	preambles: readonly Preamble[],
	query: string,
	category = 'all',
): readonly Preamble[] {
	return preambles.filter((entry) => {
		if (!matchesPreambleFilter(entry, query)) return false;
		if (category === 'project') return entry.scope.type === 'project-paths';
		return category === 'all' || Boolean(entry.builtIn) === (category === 'builtIn');
	});
}
