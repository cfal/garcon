export interface PreferenceDefinition<K extends string = string, V = unknown> {
	readonly key: K;
	readonly parse: (value: unknown) => V;
}

export function booleanPreference<const K extends string>(
	key: K,
	fallback: boolean,
): PreferenceDefinition<K, boolean> {
	return {
		key,
		parse: (value) => (typeof value === 'boolean' ? value : fallback),
	};
}

export function choicePreference<const K extends string, V>(
	key: K,
	isValue: (value: unknown) => value is V,
	fallback: V,
): PreferenceDefinition<K, V> {
	return {
		key,
		parse: (value) => (isValue(value) ? value : fallback),
	};
}

export type PreferenceValues<D extends readonly PreferenceDefinition[]> = {
	[X in D[number] as X['key']]: ReturnType<X['parse']>;
};

export function preferenceParsers<D extends PreferenceDefinition>(
	definitions: readonly D[],
): { [X in D as X['key']]: X['parse'] } {
	return Object.fromEntries(
		definitions.map((definition) => [definition.key, definition.parse]),
	) as { [X in D as X['key']]: X['parse'] };
}

export function parsePreferences<D extends readonly PreferenceDefinition[]>(
	definitions: D,
	value: (definition: D[number]) => unknown,
): PreferenceValues<D> {
	const parsed: Record<string, unknown> = {};
	for (const definition of definitions) {
		parsed[definition.key] = definition.parse(value(definition));
	}
	return parsed as PreferenceValues<D>;
}
