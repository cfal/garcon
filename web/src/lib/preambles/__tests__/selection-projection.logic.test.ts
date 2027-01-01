import { globalPreamble } from '$lib/components/preambles/__tests__/preamble-fixtures';
import { describe, expect, it } from 'vitest';
import { projectDraftSelection } from '$lib/preambles/selection-projection';
import type { Preamble, PreambleId } from '$shared/preambles';

const ID_A: PreambleId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const ID_B: PreambleId = '80becfa6-c9c7-4b31-9190-fd23c0bedf9c';
const ID_MISSING: PreambleId = '936903ad-8b98-43eb-a7d4-c17ce0dc18d8';

function preamble(id: PreambleId, overrides: Partial<Preamble> = {}): Preamble {
	return { ...globalPreamble(id, `Title ${id}`, `Body ${id}`), ...overrides };
}

describe('projectDraftSelection', () => {
	it('keeps missing and masked entries in order, whatever their projects', () => {
		const rows = projectDraftSelection({
			draftIds: [ID_MISSING, ID_A, ID_B],
			savedProjection: null,
			catalog: {
				preambles: [
					preamble(ID_A, { content: '' }),
					preamble(ID_B, {
						enabled: false,
						scope: { type: 'project-paths', rules: [{ projectPath: '/other', includeNested: true }] },
					}),
				],
			},
		});
		expect(rows.map((row) => [row.id, row.missing])).toEqual([
			[ID_MISSING, true],
			[ID_A, true],
			[ID_B, false],
		]);
	});

	it('takes a missing group from the server until the catalog is newer', () => {
		const member = ID_A + ':member';
		const input = {
			catalog: { revision: 3, preambles: [preamble(ID_A, { content: '', script: 'source' })] },
			savedProjection: {
				catalogRevision: 3,
				eligiblePreambles: [],
				unavailable: [{ id: member, reason: 'missing' }],
			},
			draftIds: [member, ID_A],
		} as const;
		expect(projectDraftSelection(input).map((row) => row.missing)).toEqual([true, false]);
		expect(
			projectDraftSelection({ ...input, catalog: { ...input.catalog, revision: 4 } })[0]!.missing,
		).toBe(false);
	});

	it('prefers the current catalog title and falls back to the saved one', () => {
		const savedProjection = {
			catalogRevision: 3,
			eligiblePreambles: [{ id: ID_A, title: 'Saved title' }],
			unavailable: [],
		};
		const title = (preambles: Preamble[]) =>
			projectDraftSelection({ draftIds: [ID_A], savedProjection, catalog: { preambles } })[0]!.title;
		expect(title([preamble(ID_A)])).toBe(`Title ${ID_A}`);
		expect(title([])).toBe('Saved title');
	});
});
