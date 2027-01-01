import type { Preamble } from '$shared/preambles';

export function scriptDescription(script: string): string {
	return /^[ \t]*description\s*=\s*(["'])([^\n]*?)\1/m.exec(script)?.[2] ?? '';
}

export function isManualOnly(preamble: Preamble | null): boolean {
	return (
		preamble?.id === '5bdf6aa6-6abe-4e97-8e40-be733a45c340' &&
		(preamble.builtIn === true ||
			preamble.content ===
				'Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.')
	);
}

export function isScriptPreamble(preamble: Preamble): boolean {
	return preamble.script !== undefined || isManualOnly(preamble);
}

export function hasInsertableContent(preamble: Preamble): boolean {
	return Boolean(preamble.content || preamble.script);
}

export function firstContentLine(text: string): string {
	let start = 0;
	while (start < text.length) {
		const end = text.indexOf('\n', start);
		const line = (end < 0 ? text.slice(start) : text.slice(start, end)).trim();
		if (line) return line;
		if (end < 0) break;
		start = end + 1;
	}
	return '';
}

export function matchesPreambleFilter(preamble: Preamble, query: string): boolean {
	const needle = query.trim().toLowerCase();
	if (!needle) return true;
	const paths =
		preamble.scope.type === 'project-paths'
			? preamble.scope.rules.map((rule) => rule.projectPath)
			: [];
	return [
		preamble.title,
		preamble.snippetShortName ?? '',
		preamble.script ?? preamble.content,
		preamble.defaultArguments ?? '',
		...paths,
	].some((value) => value.toLowerCase().includes(needle));
}

export function filterPreambles(preambles: readonly Preamble[], query: string) {
	const matches = preambles.filter((entry) => matchesPreambleFilter(entry, query));
	const automatic = matches.filter((entry) => entry.enabled);
	const builtin = matches.filter((entry) => entry.builtIn === true);
	const all = matches.sort((a, b) => Number(!!a.builtIn) - Number(!!b.builtIn));
	const script: Preamble[] = [];
	const prompt: Preamble[] = [];
	for (const entry of all) {
		(isScriptPreamble(entry) ? script : prompt).push(entry);
	}
	return { all, builtin, prompt, script, automatic };
}
