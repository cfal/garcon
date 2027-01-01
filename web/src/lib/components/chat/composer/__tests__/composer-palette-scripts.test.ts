import { describe, expect, it, vi } from 'vitest';
import type { Preamble } from '$shared/preambles';
import { ComposerSnippetPaletteState } from '../composer-snippet-palette-state.svelte.js';
import { selectableScripts, selectableSnippets } from '$lib/snippets/selectable-snippet';

const scriptPre = (id: string, title: string, shortName?: string): Preamble => ({
	id,
	enabled: false,
	title,
	content: '',
	script: `preamble(name="${title}")\ndescription="Oracle finder"\n`,
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
	...(shortName !== undefined ? { snippetShortName: shortName } : {}),
});

function state(query: string) {
	const items = selectableSnippets(
		[{ id: 'sn1', shortName: 'review', template: 'Review code', defaultArguments: '', createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z' }],
		[],
		selectableScripts([
			scriptPre('s1', 'Script: garcon-amp', 'amp'),
			scriptPre('s2', 'Script: garcon-task', 'task'),
			scriptPre('s3', 'Script: custom-unnamed'),
			scriptPre('s4', 'Script: other', 'aamp'),
			scriptPre('s5', 'review'),
		], '/repo'),
	);
	const onAttach = vi.fn(() => true);
	const palette = new ComposerSnippetPaletteState('uid', {
		get snippets() { return items; },
		get interactionKey() { return 'k'; },
		get contextAvailable() { return true; },
		onOpenChange: vi.fn(),
		onInsert: vi.fn(async () => 'inserted' as const),
		onAttach,
		onReturnFocus: vi.fn(),
		onEditSnippets: vi.fn(),
	});
	palette.query = query;
	return { palette, onAttach };
}

describe('palette state with mixed scripts and snippets', () => {
	it('ranks exact short name first and matches script title and description in filteredSnippets', () => {
		const first = state('AMP').palette.filteredSnippets[0];
		expect(first.source === 'script' && first.id).toBe('s1');
		expect(state('review').palette.filteredSnippets.map((item) => item.id)).toEqual(['sn1', 's5']);

		const byTitle = state('garcon-task').palette.filteredSnippets.map((item) => item.id);
		expect(byTitle).toContain('s2');
		const byDesc = state('Oracle finder').palette.filteredSnippets.map((item) => item.id);
		expect(byDesc).toContain('s1');
		expect(byDesc).toContain('s3');
	});

	it('selects a script row through onAttach without snippet insertion', () => {
		const { palette, onAttach } = state('custom-unnamed');
		const item = palette.filteredSnippets[0];
		expect(item.id).toBe('s3');
		palette.selectSnippet(item);
		expect(onAttach).toHaveBeenCalledWith(item);
	});
});
