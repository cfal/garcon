import { describe, expect, it } from 'vitest';
import { filterPreambles, matchesPreambleFilter } from '../preamble-filter';
import type { Preamble } from '$shared/preambles';

const PREAMBLE_A = '3502b645-222b-49d2-ac39-1c91f9fb1174';
const PREAMBLE_B = '80becfa6-c9c7-4b31-9190-fd23c0bedf9c';

function preamble(overrides: Partial<Preamble> = {}): Preamble {
	return {
		id: PREAMBLE_A,
		enabled: true,
		title: 'Repository conventions',
		content: 'Run focused checks first.',
		scope: {
			type: 'project-paths',
			rules: [{ projectPath: '/workspace/project', includeNested: true }],
		},
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
		...overrides,
	};
}

describe('preamble filter', () => {
	it('matches title, body, and project path case-insensitively', () => {
		const item = preamble();
		expect(matchesPreambleFilter(item, 'repository')).toBe(true);
		expect(matchesPreambleFilter(item, 'FOCUSED CHECKS')).toBe(true);
		expect(matchesPreambleFilter(item, '/WORKSPACE/PROJECT')).toBe(true);
		expect(matchesPreambleFilter(item, 'unrelated')).toBe(false);
	});

	it('preserves catalog order and treats whitespace as no filter', () => {
		const items = [
			preamble({ id: PREAMBLE_A, title: 'Shared title' }),
			preamble({ id: PREAMBLE_B, title: 'Shared title' }),
		];
		expect(filterPreambles(items, 'shared').all.map((item) => item.id)).toEqual([
			PREAMBLE_A,
			PREAMBLE_B,
		]);
		expect(filterPreambles(items, '   ').all).toEqual(items);
	});

	it('finds preambles by assigned short name', () => {
		const item = preamble({ script: 'return 1', content: '', snippetShortName: 'amp' });
		expect(matchesPreambleFilter(item, 'AMP')).toBe(true);
		expect(matchesPreambleFilter(preamble({ snippetShortName: undefined }), 'amp')).toBe(false);
	});

	it('groups personal entries first except when showing automatic order', () => {
		const script = preamble({ builtIn: true, content: '', script: 'import review' });
		const text = preamble({ id: PREAMBLE_B, defaultArguments: 'staged' });
		const manual = preamble({ enabled: false });
		const items = [script, text, manual];
		expect(filterPreambles(items, '').all).toEqual([text, manual, script]);
		expect(filterPreambles(items, '').automatic).toEqual([script, text]);
		expect(filterPreambles(items, 'review').script).toEqual([script]);
		expect(filterPreambles(items, 'staged').prompt).toEqual([text]);
	});

	it('offers shipped entries under builtin and keeps own-first order elsewhere', () => {
		const scriptBuiltIn = preamble({ id: PREAMBLE_A, builtIn: true, content: '', script: 'pass' });
		const promptBuiltIn = preamble({ id: PREAMBLE_B, builtIn: true, content: 'Built prompt' });
		const ownScript = preamble({ id: 'own-script', enabled: false, content: '', script: 'pass' });
		const ownText = preamble({ id: 'own-text', enabled: false, content: 'Own body' });
		const items = [scriptBuiltIn, promptBuiltIn, ownScript, ownText];
		const filtered = filterPreambles(items, '');
		expect(filtered.builtin).toEqual([scriptBuiltIn, promptBuiltIn]);
		expect(filtered.all).toEqual([ownScript, ownText, scriptBuiltIn, promptBuiltIn]);
		expect(filtered.prompt).toEqual([ownText, promptBuiltIn]);
		expect(filtered.script).toEqual([ownScript, scriptBuiltIn]);
	});

	it('keeps disabled preambles searchable', () => {
		expect(matchesPreambleFilter(preamble({ enabled: false }), 'repository')).toBe(true);
	});
});
