import * as m from '$lib/paraglide/messages.js';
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

export function snippetShortNameHelp(input: { name: string; script: boolean; trigger: string }): string {
	if (!input.name) {
		return input.script
			? m.preambles_snippet_short_name_script_unnamed_help({ trigger: input.trigger })
			: m.preambles_snippet_short_name_unnamed_help({ trigger: input.trigger });
	}
	return input.script
		? m.preambles_snippet_short_name_script_help({ name: input.name, trigger: input.trigger })
		: m.preambles_snippet_short_name_help({ name: input.name, trigger: input.trigger });
}
