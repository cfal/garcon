import {
	preambleCatalogId,
	type PreambleId,
	type PreambleSelectionProjection,
	type PreamblesSnapshot,
} from '$shared/preambles';

interface DraftSelectionRow {
	readonly id: PreambleId;
	readonly title: string | null;
	readonly missing: boolean;
}

export function projectDraftSelection(input: {
	readonly draftIds: readonly PreambleId[];
	readonly savedProjection: PreambleSelectionProjection | null;
	readonly catalog: Pick<PreamblesSnapshot, 'preambles'> & { readonly revision?: number };
}): DraftSelectionRow[] {
	const { catalog, savedProjection: saved } = input;
	const byId = new Map(catalog.preambles.map((preamble) => [preamble.id, preamble]));
	const savedTitles = new Map(
		saved?.eligiblePreambles.map((entry) => [entry.id, entry.title]) ?? [],
	);
	const unavailable = new Set(
		saved && saved.catalogRevision >= (catalog.revision ?? 0)
			? saved.unavailable.map((entry) => entry.id)
			: [],
	);
	return input.draftIds.map((id) => {
		const preamble = byId.get(preambleCatalogId(id));
		return {
			id,
			title: preamble?.title ?? savedTitles.get(id) ?? null,
			missing: unavailable.has(id) || !(preamble?.content || preamble?.script),
		};
	});
}

export function selectPreambleGroup(ids: readonly PreambleId[], selection: PreambleId): PreambleId[] {
	const index = ids.findIndex((id) => preambleCatalogId(id) === preambleCatalogId(selection));
	if (index < 0) return [...ids, selection];
	return ids.map((id, position) => position === index ? selection : id);
}
