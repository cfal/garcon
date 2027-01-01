import { describe, expect, it } from 'vitest';
import { compareSnippetShortNames, type Snippet } from '$shared/snippets';
import type { Preamble } from '$shared/preambles';
import {
	paletteItemDetail,
	preambleToSelectable,
	selectableScripts,
	selectableSnippets,
} from '../selectable-snippet';

const base: Preamble = {
	id: '00000000-0000-4000-8000-000000000001',
	enabled: false,
	title: 'Script: garcon-amp',
	content: '',
	script: 'preamble(name="Amp")',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const snippet = (id: string, shortName: string): Snippet => ({
	id,
	shortName,
	template: `Body of ${shortName}`,
	defaultArguments: '',
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
});

describe('selectable scripts and palette items', () => {
	it('uses the assigned short name, or the whole title without one', () => {
		const named = selectableScripts([{ ...base, snippetShortName: 'amp' }], '/workspace');
		expect(named[0].shortName).toBe('amp');
		expect(named[0].title).toBe('Script: garcon-amp');
		const unnamed = selectableScripts([{ ...base, snippetShortName: undefined }], '/workspace');
		expect(unnamed[0].shortName).toBe('Script: garcon-amp');
	});

	it('sorts scripts and snippets together by displayed name', () => {
		const snippets = [snippet('n1', 'zebra'), snippet('n2', 'alpha')];
		const scripts = selectableScripts([
			{ ...base, id: 's1', title: 'Script: garcon-task', snippetShortName: 'task' },
			{ ...base, id: 's2', title: 'Custom beta script', snippetShortName: undefined },
			{ ...base, id: 's3', title: 'Script: garcon-amp', snippetShortName: 'amp' },
		], '/workspace');
		const items = selectableSnippets(snippets, [], scripts);
		const labels = items.map((item) => item.shortName);
		const expected = [...labels].sort(compareSnippetShortNames);
		expect(labels).toEqual(expected);
		expect(labels).toEqual(['alpha', 'amp', 'Custom beta script', 'task', 'zebra']);
	});

	it('never exposes script preambles as text snippet expansion items', () => {
		expect(preambleToSelectable({ ...base, snippetShortName: 'amp' })).toBeNull();
	});

	it('shows title and description under a named script and only description under a nameless one', () => {
		const withDesc = { ...base, script: 'preamble(name="Amp")\ndescription="Oracle, Finder"\n' };
		const named = selectableScripts([{ ...withDesc, snippetShortName: 'amp' }], '/workspace')[0];
		const nameless = selectableScripts([{ ...withDesc, snippetShortName: undefined }], '/workspace')[0];
		expect(paletteItemDetail(named)).toBe('Script: garcon-amp · Oracle, Finder');
		const bareNamed = selectableScripts([{ ...base, snippetShortName: 'amp' }], '/workspace')[0];
		expect(paletteItemDetail(bareNamed)).toBe('Script: garcon-amp');
		expect(paletteItemDetail(nameless)).toBe('Oracle, Finder');
		const snip = selectableSnippets([snippet('n1', 'alpha')], [])[0];
		expect(paletteItemDetail(snip)).toBe('Body of alpha');
	});
});
