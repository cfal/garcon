import { isScriptPreamble } from '$lib/preambles/preamble-filter.js';
import { preambleCatalogId, type Preamble } from '$shared/preambles';

export function preambleScriptKind(
	preambles: readonly Preamble[],
	selectionId: string,
): boolean | null {
	const baseId = preambleCatalogId(selectionId);
	const found = preambles.find((preamble) => preamble.id === baseId);
	return found ? isScriptPreamble(found) : null;
}

export function downloadPreamble(title: string, content: string, isScript: boolean): void {
	const link = document.createElement('a');
	link.href = URL.createObjectURL(
		new Blob([content], { type: isScript ? 'text/x-python' : 'text/markdown' }),
	);
	link.download = `${title.trim().replace(/[^a-z0-9_-]+/giu, '-') || (isScript ? 'script' : 'prompt')}.${isScript ? 'py' : 'md'}`;
	link.click();
	setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}
