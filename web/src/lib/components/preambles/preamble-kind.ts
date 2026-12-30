import { preambleCatalogId, type Preamble } from '$shared/preambles';

export function isManualOnly(preamble: Preamble | null): boolean {
	return (
		preamble?.id === '5bdf6aa6-6abe-4e97-8e40-be733a45c340' &&
		(preamble.builtIn === true ||
			preamble.content ===
				'Garcon supplies current Script capabilities when applying this explicitly selected preamble. Editing this text converts it to an ordinary custom preamble.')
	);
}

export function preambleScriptKind(
	preambles: readonly Preamble[],
	selectionId: string,
): boolean | null {
	const baseId = preambleCatalogId(selectionId);
	const found = preambles.find((preamble) => preamble.id === baseId);
	return found ? found.script !== undefined || isManualOnly(found) : null;
}
