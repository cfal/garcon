import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

interface PluralMessage {
	readonly declarations: readonly string[];
	readonly selectors?: readonly string[];
	readonly match: Readonly<Record<string, string>>;
}
type Message = string | readonly PluralMessage[];
type Catalog = Readonly<Record<string, Message>>;

function patterns(message: Message): string[] {
	return typeof message === 'string'
		? [message]
		: message.flatMap((variant) => Object.values(variant.match));
}

function displayedInputs(pattern: string): string[] {
	return Array.from(pattern.matchAll(/\{([^{}]+)\}/g), ([, name]) => name!);
}

function inputCounts(pattern: string): Map<string, number> {
	const counts = new Map<string, number>();
	for (const name of displayedInputs(pattern)) {
		counts.set(name, (counts.get(name) ?? 0) + 1);
	}
	return counts;
}

function allDisplayedInputs(message: Message): string[] {
	return [
		...new Set(patterns(message).flatMap(displayedInputs)),
	].sort();
}

function maxInputCounts(message: Message): Map<string, number> {
	const counts = new Map<string, number>();
	for (const pattern of patterns(message)) {
		for (const [name, count] of inputCounts(pattern)) {
			counts.set(name, Math.max(counts.get(name) ?? 0, count));
		}
	}
	return counts;
}

function categoryOf(key: string): string {
	return key.slice(key.lastIndexOf('=') + 1);
}

function forms(message: Message): Array<{ category: string; pattern: string }> {
	if (typeof message === 'string') return [{ category: 'other', pattern: message }];
	return message.flatMap((variant) =>
		Object.entries(variant.match).map(([key, pattern]) => ({
			category: categoryOf(key),
			pattern,
		})),
	);
}

function pluralSelectorInputs(message: Message): string[] {
	if (typeof message === 'string') return [];
	const names = message.flatMap(({ declarations }) =>
		declarations.flatMap((declaration) => declaration.match(/^local\s+\w+\s*=\s*(\w+)\s*:\s*plural$/)?.[1] ?? []),
	);
	return [...new Set(names)].sort();
}

function hasForms(message: Message): boolean {
	return typeof message === 'string'
		? true
		: message.some((variant) => Object.keys(variant.match).length > 0);
}

function expectedFormInputs(source: Message, category: string): string[] {
	if (typeof source === 'string') return [...new Set(displayedInputs(source))].sort();
	const sourceForms = forms(source);
	const sameCategory = sourceForms
		.filter((form) => form.category === category)
		.map((form) => form.pattern);
	const other = sourceForms
		.filter((form) => form.category === 'other')
		.map((form) => form.pattern);
	const selected = sameCategory.length > 0 ? sameCategory : other.length > 0 ? other : patterns(source);
	return [...new Set(selected.flatMap(displayedInputs))].sort();
}

function missingPluralCategories(message: Message, locale: string): string[] {
	if (typeof message === 'string') return [];
	const present = new Set(forms(message).map(({ category }) => category));
	if (present.has('*')) return [];
	return new Intl.PluralRules(locale).resolvedOptions().pluralCategories.filter(
		(category) => !present.has(category),
	);
}

function plainText(pattern: string): string {
	return pattern.replace(/\{[^{}]+\}/g, ' ').replace(/\s+/g, ' ').trim();
}

function wordCount(text: string): number {
	return text.match(/\p{L}[\p{L}\p{N}]*/gu)?.length ?? 0;
}

function copiesEnglish(source: Message, translated: Message): boolean {
	const english = new Set(
		patterns(source)
			.map(plainText)
			.filter((pattern) => wordCount(pattern) >= 4),
	);
	return patterns(translated).some((pattern) => {
		const text = plainText(pattern);
		return wordCount(text) >= 4 && english.has(text);
	});
}

export function catalogProblems(
	english: Catalog,
	translation: Catalog,
	locale = 'en',
): string[] {
	const problems: string[] = [];
	for (const [key, source] of Object.entries(english)) {
		if (key.startsWith('$')) continue;
		const translated = translation[key];
		if (translated === undefined) {
			problems.push(`${key}: missing`);
			continue;
		}
		if (!hasForms(source)) {
			problems.push(`${key}: plural has no forms`);
			continue;
		}
		if (!hasForms(translated)) {
			problems.push(`${key}: plural has no forms`);
			continue;
		}
		if (patterns(translated).some((pattern) => !pattern.trim())) problems.push(`${key}: empty`);
		const expected = allDisplayedInputs(source);
		const translatedPatterns = patterns(translated);
		const translatedForms = forms(translated);
		const translatedSelectors = pluralSelectorInputs(translated);
		const missingFormInputs = translatedForms.some(({ category, pattern }) => {
			const present = new Set(displayedInputs(pattern));
			return expectedFormInputs(source, category).some(
				(name) =>
					!present.has(name)
					&& !(category === 'one' && translatedSelectors.includes(name)),
			);
		});
		const unexpected = translatedPatterns.some((pattern) =>
			displayedInputs(pattern).some((name) => !expected.includes(name)),
		);
		const sourceCounts = maxInputCounts(source);
		const repeated = translatedPatterns.some((pattern) =>
			[...inputCounts(pattern)].some(
				([name, count]) => count > (sourceCounts.get(name) ?? 0),
			),
		);
		const missingCategories = missingPluralCategories(translated, locale);
		const sourceSelectors = pluralSelectorInputs(source);
		const selectorsMatch =
			typeof source === 'string' ||
			typeof translated === 'string' ||
			sourceSelectors.join() === translatedSelectors.join();
		const details: string[] = [];
		if (missingFormInputs || unexpected) details.push(`inputs must be {${expected.join('}, {')}}`);
		if (repeated) details.push('inputs must not repeat');
		if (!selectorsMatch) details.push(`plural must select by ${sourceSelectors.join(', ')}`);
		if (missingCategories.length > 0) details.push(`plural must cover ${missingCategories.join(', ')}`);
		if (details.length > 0) problems.push(`${key}: ${details.join('; ')}`);
		if (copiesEnglish(source, translated)) {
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
		const problems: string[] = [];
		if (source !== JSON.stringify(parsed, null, '\t') + '\n') {
			problems.push("catalog must equal JSON.stringify(JSON.parse(source), null, '\\t') + '\\n'");
		}
		if (locale !== baseLocale) problems.push(...catalogProblems(english, parsed, locale));
		return problems.map((problem) => `messages/${locale}.json: ${problem}`);
	});
}

if (import.meta.main) {
	const problems = translationProblems(
		process.argv[2] ? resolve(process.argv[2]) : resolve(import.meta.dir, '..'),
	);
	if (problems.length > 0) {
		console.error(problems.join('\n'));
		process.exitCode = 1;
	}
}
