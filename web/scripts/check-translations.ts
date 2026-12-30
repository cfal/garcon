import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

interface PluralMessage {
	readonly declarations: readonly string[];
	readonly match: Readonly<Record<string, string>>;
}
type Message = string | readonly PluralMessage[];
type Catalog = Readonly<Record<string, Message>>;

function forms(message: Message): Array<{ category: string; pattern: string }> {
	if (typeof message === 'string') return [{ category: 'other', pattern: message }];
	return message.flatMap(({ match }) =>
		Object.entries(match).map(([key, pattern]) => ({ category: key.split('=')[1]!, pattern })),
	);
}

function plural(message: Message): { selector: string; input: string } | undefined {
	if (typeof message === 'string') return undefined;
	const declarations = message.flatMap((variant) => variant.declarations).join('\n');
	const [, selector, input] = declarations.match(/^local\s+(\w+)\s*=\s*(\w+)\s*:\s*plural$/m) ?? [];
	return { selector: selector ?? '', input: input ?? '' };
}

function inputs(pattern: string): string[] {
	return Array.from(pattern.matchAll(/\{([^{}]+)\}/g), ([, name]) => name!);
}

function timesShown(pattern: string, name: string): number {
	return inputs(pattern).filter((input) => input === name).length;
}

function longText(pattern: string): string {
	const text = pattern
		.replace(/\{[^{}]+\}/g, ' ')
		.replace(/\s+/g, ' ')
		.trim();
	return (text.match(/\p{L}[\p{L}\p{N}]*/gu)?.length ?? 0) >= 4 ? text : '';
}

export function pluralProblems(catalog: Catalog, locale: string): string[] {
	const { pluralCategories } = new Intl.PluralRules(locale).resolvedOptions();
	return Object.entries(catalog).flatMap(([key, message]) => {
		if (typeof message === 'string') return [];
		const covered = message.flatMap(({ match }) => Object.keys(match));
		const form = (category: string) => `${plural(message)?.selector}=${category}`;
		const allowed = [...pluralCategories, '*'].map(form);
		if (message.length > 1 || covered.some((name) => !allowed.includes(name))) {
			return [`${key}: plural must be one definition with one declared selector`];
		}
		const missing = covered.includes(form('*'))
			? []
			: pluralCategories.filter((category) => !covered.includes(form(category)));
		return missing.length > 0 ? [`${key}: plural must cover ${missing.join(', ')}`] : [];
	});
}

export function catalogProblems(english: Catalog, translation: Catalog): string[] {
	const problems: string[] = [];
	for (const [key, source] of Object.entries(english)) {
		if (key.startsWith('$')) continue;
		const translated = translation[key];
		if (translated === undefined) {
			problems.push(`${key}: missing`);
			continue;
		}
		const sourceForms = forms(source);
		const translatedForms = forms(translated);
		const sourceForm = (name: string) => sourceForms.find(({ category }) => category === name);
		const missesInput = translatedForms.some(({ category, pattern }) => {
			const expected = sourceForm(category) ?? sourceForm('other') ?? sourceForm('*');
			return inputs(expected?.pattern ?? '').some(
				(name) =>
					timesShown(pattern, name) === 0 &&
					!(category === 'one' && plural(translated)?.input === name),
			);
		});
		const addsInput = translatedForms.some(({ pattern }) =>
			inputs(pattern).some((name) =>
				sourceForms.every((form) => timesShown(form.pattern, name) < timesShown(pattern, name)),
			),
		);
		const longEnglish = new Set(
			sourceForms.map(({ pattern }) => longText(pattern)).filter(Boolean),
		);

		if (translatedForms.some(({ pattern }) => !pattern.trim())) problems.push(`${key}: empty`);
		if (missesInput || addsInput) {
			const names = new Set(sourceForms.flatMap(({ pattern }) => inputs(pattern)));
			problems.push(`${key}: inputs must be {${[...names].sort().join('}, {')}}`);
		}
		const selectedBy = plural(source)?.input;
		if (selectedBy && (plural(translated)?.input ?? selectedBy) !== selectedBy) {
			problems.push(`${key}: plural must select by ${selectedBy}`);
		}
		if (translatedForms.some(({ pattern }) => longEnglish.has(longText(pattern)))) {
			problems.push(`${key}: same as English`);
		}
	}
	for (const key of Object.keys(translation))
		if (!(key in english)) problems.push(`${key}: not in English`);
	return problems;
}

export function translationProblems(webDir: string): string[] {
	const read = (path: string) => readFileSync(join(webDir, path), 'utf8');
	const { baseLocale, locales } = JSON.parse(read('project.inlang/settings.json')) as {
		baseLocale: string;
		locales: string[];
	};
	const english = JSON.parse(read(`messages/${baseLocale}.json`)) as Catalog;
	return locales.flatMap((locale) => {
		const source = read(`messages/${locale}.json`);
		const parsed = JSON.parse(source) as Catalog;
		return [
			...(source === JSON.stringify(parsed, null, '\t') + '\n'
				? []
				: ["catalog must equal JSON.stringify(JSON.parse(source), null, '\\t') + '\\n'"]),
			...pluralProblems(parsed, locale),
			...(locale === baseLocale ? [] : catalogProblems(english, parsed)),
		].map((problem) => `messages/${locale}.json: ${problem}`);
	});
}

if (import.meta.main) {
	const problems = translationProblems(resolve(import.meta.dir, '..'));
	if (problems.length > 0) {
		console.error(problems.join('\n'));
		process.exitCode = 1;
	}
}
