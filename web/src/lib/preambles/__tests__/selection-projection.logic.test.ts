import { describe, expect, it } from 'vitest';
import {
	candidateUnavailableReason,
	projectDraftSelection,
} from '$lib/preambles/selection-projection';
import type { Preamble, PreambleId } from '$shared/preambles';

const ID_A: PreambleId = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const ID_B: PreambleId = '80becfa6-c9c7-4b31-9190-fd23c0bedf9c';
const ID_MISSING: PreambleId = '936903ad-8b98-43eb-a7d4-c17ce0dc18d8';

function preamble(id: PreambleId, overrides: Partial<Preamble> = {}): Preamble {
	return {
		id,
		enabled: true,
		title: `Title ${id}`,
		content: `Body ${id}`,
		scope: { type: 'global' },
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
		...overrides,
	};
}

describe('projectDraftSelection', () => {
	it('reports broken text and scripts as unavailable even with source retained', () => {
		const result = projectDraftSelection({
			draftIds: [ID_A, ID_B],
			savedProjection: null,
			catalog: {
				preambles: [preamble(ID_A), preamble(ID_B, { content: '', script: 'source' })],
				textErrors: { [ID_A]: 'Combined limit' },
				scriptErrors: { [ID_B]: 'Combined limit' },
			},
			canonicalProjectPath: '/repo',
		});
		expect(result.rows.map((row) => row.reason)).toEqual(['missing', 'missing']);
		expect(candidateUnavailableReason(preamble(ID_A, { content: '' }), '/repo')).toBe('missing');
	});

	it('keeps missing IDs in order and treats selected manual-only entries as eligible', () => {
		const projected = projectDraftSelection({
			draftIds: [ID_MISSING, ID_A, ID_B],
			savedProjection: null,
			catalog: {
				preambles: [preamble(ID_A), preamble(ID_B, { enabled: false })],
			},
			canonicalProjectPath: '/repo',
		});
		expect(projected.rows.map((row) => [row.id, row.reason])).toEqual([
			[ID_MISSING, 'missing'],
			[ID_A, null],
			[ID_B, null],
		]);
		expect(projected.eligibleCount).toBe(2);
	});

	it('checks named roles and candidates against the executor owning the same path', () => {
		const remote = '9f188b65-d3b4-488a-8154-499f42f79978';
		const scoped = (executorId?: string) => preamble(ID_A, {
			content: '', script: 'source',
			scope: { type: 'project-paths', rules: [{ projectPath: '/repo', includeNested: true, executorId }] },
		});
		for (const path of ['/repo', '/repo/nested']) {
			expect(candidateUnavailableReason(scoped(), path, remote)).toBe('out-of-scope');
			expect(candidateUnavailableReason(scoped(remote), path, null)).toBe('out-of-scope');
			expect(candidateUnavailableReason(scoped(remote), path, remote)).toBeNull();
			const projected = projectDraftSelection({
				draftIds: [ID_A + ':member'], catalog: { preambles: [scoped()] },
				canonicalProjectPath: path, executorId: remote, savedProjection: null,
			});
			expect(projected.rows[0]?.reason).toBe('out-of-scope');
			expect(projected.eligibleCount).toBe(0);
		}
	});

	it('keeps the server reason for an unavailable named group without marking default missing', () => {
		const member = ID_A + ':member';
		const input = {
			catalog: { preambles: [preamble(ID_A, { content: '', script: 'source' }), preamble(ID_B)] },
			canonicalProjectPath: '/repo',
			savedProjection: {
				catalogRevision: 3, eligiblePreambles: [],
				unavailable: [{ id: member, reason: 'missing' }, { id: ID_B, reason: 'out-of-scope' }],
			},
		} as const;
		const selected = projectDraftSelection({ ...input, draftIds: [member, ID_B] });
		expect(selected.rows.map((row) => row.reason)).toEqual(['missing', 'out-of-scope']);
		expect(projectDraftSelection({ ...input, draftIds: [ID_A] }).eligibleCount).toBe(1);
	});

	it('reports out-of-scope rows for non-matching project paths', () => {
		const scoped = preamble(ID_A, {
			scope: {
				type: 'project-paths',
				rules: [{ projectPath: '/work/project', includeNested: true }],
			},
		});
		const projected = projectDraftSelection({
			draftIds: [ID_A],
			savedProjection: null,
			catalog: { preambles: [scoped] },
			canonicalProjectPath: '/work/other',
		});
		expect(projected.rows[0]!.reason).toBe('out-of-scope');
		expect(projected.eligibleCount).toBe(0);
	});

	it('matches exact and nested scopes without sibling-prefix confusion', () => {
		const exact = preamble(ID_A, {
			scope: {
				type: 'project-paths',
				rules: [{ projectPath: '/work/project', includeNested: false }],
			},
		});
		const nested = preamble(ID_B, {
			scope: {
				type: 'project-paths',
				rules: [{ projectPath: '/work/project', includeNested: true }],
			},
		});
		const inside = projectDraftSelection({
			draftIds: [ID_A, ID_B],
			savedProjection: null,
			catalog: { preambles: [exact, nested] },
			canonicalProjectPath: '/work/project/child',
		});
		expect(inside.rows.map((row) => row.reason)).toEqual(['out-of-scope', null]);

		const sibling = projectDraftSelection({
			draftIds: [ID_A, ID_B],
			savedProjection: null,
			catalog: { preambles: [exact, nested] },
			canonicalProjectPath: '/work/project-other',
		});
		expect(sibling.rows.map((row) => row.reason)).toEqual(['out-of-scope', 'out-of-scope']);
	});

	it('matches canonical executor paths without changing case or literal backslashes', () => {
		const scoped = preamble(ID_A, {
			scope: {
				type: 'project-paths',
				rules: [{ projectPath: 'C:/work/project', includeNested: true }],
			},
		});
		for (const [projectPath, reason] of [
			['C:/work/project', null],
			['C:/work/project/child', null],
			['c:/work/project', 'out-of-scope'],
			['C:\\work\\project\\child', 'out-of-scope'],
			['c:/work/project-other', 'out-of-scope'],
			['d:/work/project/child', 'out-of-scope'],
		] as const) {
			const projected = projectDraftSelection({
				draftIds: [ID_A],
				savedProjection: null,
				catalog: { preambles: [scoped] },
				canonicalProjectPath: projectPath,
			});
			expect(projected.rows[0]!.reason).toBe(reason);
		}
	});

	it('keeps spaced siblings distinct in selected rows and candidate eligibility', () => {
		const exact = preamble(ID_A, {
			scope: { type: 'project-paths', rules: [{ projectPath: '/repo ', includeNested: false }] },
		});
		const nested = preamble(ID_B, {
			scope: { type: 'project-paths', rules: [{ projectPath: '/repo ', includeNested: true }] },
		});
		for (const [projectPath, reasons] of [
			['/repo ', [null, null]],
			['/repo', ['out-of-scope', 'out-of-scope']],
			['/repo /child', ['out-of-scope', null]],
			['/repo/child', ['out-of-scope', 'out-of-scope']],
		] as const) {
			const projected = projectDraftSelection({
				draftIds: [ID_A, ID_B], savedProjection: null,
				catalog: { preambles: [exact, nested] }, canonicalProjectPath: projectPath,
			});
			expect(projected.rows.map(row => row.reason)).toEqual(reasons);
			expect([exact, nested].map(entry => candidateUnavailableReason(entry, projectPath))).toEqual(reasons);
		}
	});

	it('prefers the current catalog title after an eligible preamble is renamed', () => {
		const projected = projectDraftSelection({
			draftIds: [ID_A],
			savedProjection: {
				catalogRevision: 3,
				eligiblePreambles: [{ id: ID_A, title: 'Saved title' }],
				unavailable: [],
			},
			catalog: { preambles: [preamble(ID_A)] },
			canonicalProjectPath: '/repo',
		});
		expect(projected.rows[0]!.title).toBe(`Title ${ID_A}`);
	});
});

describe('candidateUnavailableReason', () => {
	it('excludes unavailable text even in global scope', () => {
		expect(candidateUnavailableReason(preamble(ID_A, { content: '', enabled: false }), '/repo')).not.toBeNull();
	});

	it('allows manual-only candidates but blocks out-of-scope candidates', () => {
		const scoped = preamble(ID_A, {
			scope: {
				type: 'project-paths',
				rules: [{ projectPath: '/repo', includeNested: true }],
			},
		});
		expect(candidateUnavailableReason(scoped, '/repo/child')).toBeNull();
		expect(candidateUnavailableReason(scoped, '/other')).toBe('out-of-scope');
		expect(candidateUnavailableReason(preamble(ID_B, { enabled: false }), '/repo')).toBeNull();
	});
});
