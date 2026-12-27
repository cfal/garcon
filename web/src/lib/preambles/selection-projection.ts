import { effectiveExecutorId } from '$shared/executors';
import {
	preambleCatalogId,
	type Preamble,
	type PreambleId,
	type PreambleSelectionProjection,
	type PreambleSelectionUnavailableReason,
	type PreamblesSnapshot,
} from '$shared/preambles';
import { isWithinExecutorPath } from '$shared/executor-path.js';

interface DraftSelectionRow {
	readonly id: PreambleId;
	readonly title: string | null;
	readonly reason: PreambleSelectionUnavailableReason | null;
}

export interface ProjectedDraftSelection {
	readonly rows: readonly DraftSelectionRow[];
	readonly eligibleCount: number;
}

export function projectDraftSelection(input: {
	readonly draftIds: readonly PreambleId[];
	readonly savedProjection: PreambleSelectionProjection | null;
	readonly catalog: Pick<PreamblesSnapshot, 'preambles' | 'textErrors' | 'scriptErrors'> & { readonly revision?: number };
	readonly canonicalProjectPath: string;
	readonly executorId?: string | null;
}): ProjectedDraftSelection {
	const byId = new Map(input.catalog.preambles.map((preamble) => [preamble.id, preamble]));
	const savedEligible = new Map(
		(input.savedProjection?.eligiblePreambles ?? []).map((entry) => [entry.id, entry.title]),
	);
	const currentProjection = input.savedProjection &&
		input.savedProjection.catalogRevision >= (input.catalog.revision ?? 0)
		? input.savedProjection : null;
	const savedUnavailable = new Map(
		(currentProjection?.unavailable ?? []).map((entry) => [entry.id, entry.reason]),
	);
	const rows: DraftSelectionRow[] = [];
	for (const id of input.draftIds) {
		const preamble = byId.get(preambleCatalogId(id));
		const reason = savedUnavailable.get(id) ?? (preamble
			? input.catalog.textErrors?.[preamble.id] || input.catalog.scriptErrors?.[preamble.id]
				? 'missing'
				: candidateUnavailableReason(preamble, input.canonicalProjectPath, input.executorId)
			: 'missing');
		rows.push({ id, title: preamble?.title ?? savedEligible.get(id) ?? null, reason });
	}
	return {
		rows,
		eligibleCount: rows.filter((row) => row.reason === null).length,
	};
}

export function candidateUnavailableReason(
	preamble: Preamble,
	canonicalProjectPath: string,
	executorId?: string | null,
): PreambleSelectionUnavailableReason | null {
	if (!preamble.content && !preamble.script) return 'missing';
	if (preamble.scope.type === 'global') return null;
	const target = effectiveExecutorId(executorId);
	const matches = preamble.scope.rules.some((rule) =>
		effectiveExecutorId(rule.executorId) === target &&
		(rule.includeNested
			? isWithinExecutorPath(rule.projectPath, canonicalProjectPath)
			: rule.projectPath === canonicalProjectPath),
	);
	return matches ? null : 'out-of-scope';
}

export function selectPreambleGroup(ids: readonly PreambleId[], selection: PreambleId): PreambleId[] {
	const index = ids.findIndex((id) => preambleCatalogId(id) === preambleCatalogId(selection));
	if (index < 0) return [...ids, selection];
	return ids.map((id, position) => position === index ? selection : id);
}
