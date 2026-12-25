export function normalizeTagSlug(raw: string): string {
	return raw
		.trim()
		.toLowerCase()
		.replace(/\s+/g, '-')
		.replace(/[^a-z0-9-]/g, '')
		.replace(/-{2,}/g, '-')
		.replace(/^-|-$/g, '');
}

export function normalizeTags(raw: readonly unknown[]): string[] {
	const seen = new Set<string>();
	const normalized: string[] = [];
	for (const item of raw) {
		if (typeof item !== 'string') continue;
		const tag = normalizeTagSlug(item);
		if (!tag || seen.has(tag)) continue;
		seen.add(tag);
		normalized.push(tag);
	}
	return normalized.sort();
}
