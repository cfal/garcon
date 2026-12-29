let current: string | undefined;

export function setFormatLocale(locale: string | undefined): void {
	current = locale;
}

export function formatLocale(): string | undefined {
	return current;
}

export function perFormatLocale<T>(create: (locale: string | undefined) => T): () => T {
	const created = new Map<string | undefined, T>();
	return () => {
		let formatters = created.get(current);
		if (formatters === undefined) created.set(current, (formatters = create(current)));
		return formatters;
	};
}
