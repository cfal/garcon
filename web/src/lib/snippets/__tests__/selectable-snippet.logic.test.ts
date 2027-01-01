import { describe, expect, it } from 'vitest';
import { isScriptPreamble } from '$lib/preambles/preamble-filter.js';
import type { Preamble } from '$shared/preambles';
import {
	catalogPaletteItems,
	paletteItemForPreamble,
	searchPaletteItems,
} from '../selectable-snippet';

const base: Preamble = {
	id: '00000000-0000-4000-8000-000000000001',
	enabled: false,
	title: 'Script: garcon-amp',
	content: '',
	script: 'preamble(name="Amp")\ndescription="Oracle, Finder"\n',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const prompt = (overrides: Partial<Preamble> = {}): Preamble => ({
	...base,
	id: '00000000-0000-4000-8000-000000000010',
	title: 'Review a change',
	script: undefined,
	content: 'First line of review\n\nSecond line',
	snippetShortName: undefined,
	...overrides,
});

describe('prompt and script palette items', () => {
	it('classifies scripts, prompts and All calls by kind', () => {
		expect(isScriptPreamble(base)).toBe(true);
		expect(isScriptPreamble(prompt())).toBe(false);
		const allCalls: Preamble = {
			...prompt({
				id: '5bdf6aa6-6abe-4e97-8e40-be733a45c340',
				title: 'All calls',
				content: 'Every call this chat may use right now.',
			}),
			builtIn: true,
		};
		expect(isScriptPreamble(allCalls)).toBe(true);
		const items = catalogPaletteItems([base, prompt(), allCalls]);
		expect(items.find((item) => item.id === allCalls.id)?.source).toBe('script');
	});

	it('uses alias or title as shortName and shows title · description sublines', () => {
		const named = paletteItemForPreamble({ ...base, snippetShortName: 'amp' });
		expect(named.shortName).toBe('amp');
		expect(named.alias).toBe('amp');
		expect(named.title).toBe('Script: garcon-amp');
		expect(named.detail).toBe('Script: garcon-amp · Oracle, Finder');

		const unnamed = paletteItemForPreamble({ ...base, snippetShortName: undefined });
		expect(unnamed.shortName).toBe('Script: garcon-amp');
		expect(unnamed.alias).toBe('');
		expect(unnamed.detail).toBe('Oracle, Finder');

		const bareNamed = paletteItemForPreamble({
			...base,
			script: 'preamble(name="Amp")',
			snippetShortName: 'amp',
		});
		expect(bareNamed.detail).toBe('Script: garcon-amp');

		const namedPrompt = paletteItemForPreamble(prompt({ snippetShortName: 'review' }));
		expect(namedPrompt.shortName).toBe('review');
		expect(namedPrompt.body).toBe('First line of review\n\nSecond line');
		expect(namedPrompt.detail).toBe('Review a change · First line of review');

		const namelessPrompt = paletteItemForPreamble(prompt());
		expect(namelessPrompt.shortName).toBe('Review a change');
		expect(namelessPrompt.detail).toBe('First line of review');
	});

	it('omits unreadable entries, offers unnamed prompts and filters scripts for prompt-only windows', () => {
		const items = catalogPaletteItems([
			base,
			prompt(),
			prompt({ id: '00000000-0000-4000-8000-000000000011', content: '' }),
			{ ...base, id: '00000000-0000-4000-8000-000000000012', script: '' },
		]);
		expect(items.map((item) => item.source).sort()).toEqual(['prompt', 'script']);

		const onlyPrompts = catalogPaletteItems([base, prompt()], { onlyPrompts: true });
		expect(onlyPrompts).toHaveLength(1);
		expect(onlyPrompts[0].id).toBe(prompt().id);
	});

	it('selects scripts without filtering by project or executor scope', () => {
		const scoped: Preamble = {
			...base,
			id: '00000000-0000-4000-8000-000000000099',
			title: 'Scoped script',
			snippetShortName: 'scoped',
			scope: {
				type: 'project-paths',
				rules: [
					{ executorId: 'other-executor', projectPath: '/other/project', includeNested: false },
				],
			},
		};
		expect(catalogPaletteItems([scoped]).map((item) => item.id)).toEqual([scoped.id]);
	});

	it('ranks exact, prefix, contains, title, then text matches and prefers own and named entries', () => {
		const aamp = prompt({
			id: '00000000-0000-4000-8000-000000000001',
			title: 'aamp',
			content: 'z',
		});
		const ampNamed = prompt({
			id: '00000000-0000-4000-8000-000000000002',
			title: 'Zulu prompt',
			snippetShortName: 'amp',
			content: 'z',
		});
		const myamp = prompt({
			id: '00000000-0000-4000-8000-000000000003',
			title: 'myamp',
			content: 'z',
		});
		const textHit = prompt({
			id: '00000000-0000-4000-8000-000000000004',
			title: 'Untitled helper',
			snippetShortName: 'helper',
			content: 'use amp inside body',
		});
		const items = [aamp, ampNamed, myamp, textHit].map(paletteItemForPreamble);

		expect(searchPaletteItems(items, 'amp').map((item) => item.id)).toEqual([
			ampNamed.id,
			aamp.id,
			myamp.id,
			textHit.id,
		]);
		expect(searchPaletteItems(items, '/amp').map((item) => item.id)).toEqual([
			ampNamed.id,
			aamp.id,
			myamp.id,
			textHit.id,
		]);

		const namelessAmp = prompt({
			id: '00000000-0000-4000-8000-000000000005',
			title: 'amp title',
			content: 'nothing',
		});
		const withAmp = [...items, paletteItemForPreamble(namelessAmp)];
		const ranked = searchPaletteItems(withAmp, 'amp').map((item) => item.id);
		expect(ranked.indexOf(ampNamed.id)).toBeLessThan(ranked.indexOf(namelessAmp.id));
		expect(ranked.indexOf(namelessAmp.id)).toBeLessThan(ranked.indexOf(textHit.id));

		const own = prompt({ id: '00000000-0000-4000-8000-000000000006', title: 'alpha', content: 'own body' });
		const builtIn = prompt({
			id: '00000000-0000-4000-8000-000000000007',
			title: 'beta',
			content: 'built body',
			builtIn: true,
		});
		const defaultOrder = catalogPaletteItems([builtIn, own]);
		expect(defaultOrder.map((item) => item.id)).toEqual([own.id, builtIn.id]);
	});

	it('orders unnamed prompts before scripts with the same title', () => {
		const items = catalogPaletteItems([base, prompt({ title: base.title })]);
		expect(items.map((item) => item.source)).toEqual(['prompt', 'script']);
	});

	it('searches rule paths, script descriptions, titles and aliases', () => {
		const scripts = catalogPaletteItems([{ ...base, snippetShortName: 'amp' }]);
		for (const query of ['AMP', 'garcon-amp', 'Oracle, Finder']) {
			expect(searchPaletteItems(scripts, query)).toEqual(scripts);
		}
		const scopedPrompt = prompt({
			id: '00000000-0000-4000-8000-000000000020',
			title: 'Folder helper',
			scope: {
				type: 'project-paths',
				rules: [{ projectPath: '/work/website', includeNested: false }],
			},
		});
		const other = prompt({ id: '00000000-0000-4000-8000-000000000021', title: 'Elsewhere' });
		expect(
			searchPaletteItems([other, scopedPrompt].map(paletteItemForPreamble), 'website').map(
				(i) => i.id,
			),
		).toEqual([scopedPrompt.id]);
	});
});
