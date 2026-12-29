let current: string | undefined;

export function setFormatLocale(locale: string | undefined): void {
	current = locale;
}

export function formatLocale(): string | undefined {
	return current;
}
