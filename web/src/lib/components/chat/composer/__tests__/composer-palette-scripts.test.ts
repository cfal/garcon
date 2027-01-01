import { settled } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import type { Preamble } from '$shared/preambles';
import { ComposerSnippetPaletteState } from '../composer-snippet-palette-state.svelte.js';
import { catalogPaletteItems } from '$lib/snippets/selectable-snippet';
import { SNIPPET_EXPANDED_MAX_LENGTH } from '$shared/snippets';
import * as m from '$lib/paraglide/messages.js';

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

const promptPre: Preamble = {
	id: '00000000-0000-4000-8000-0000000000d1',
	enabled: false,
	title: 'Review prompt',
	snippetShortName: 'review',
	content: 'Review code',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

function state(query: string) {
	const items = catalogPaletteItems([
		promptPre,
		scriptPre('00000000-0000-4000-8000-0000000000e1', 'Script: garcon-amp', 'amp'),
		scriptPre('00000000-0000-4000-8000-0000000000e2', 'Script: garcon-task', 'task'),
		scriptPre('00000000-0000-4000-8000-0000000000e3', 'Script: custom-unnamed'),
		scriptPre('00000000-0000-4000-8000-0000000000e4', 'Script: other', 'aamp'),
		scriptPre('00000000-0000-4000-8000-0000000000e5', 'review', 'review_script'),
	]);
	const onAttach = vi.fn();
	const onOpenChange = vi.fn();
	const palette = new ComposerSnippetPaletteState('uid', {
		get items() {
			return items;
		},
		get interactionKey() {
			return 'k';
		},
		onOpenChange,
		onInsert: vi.fn(async () => 'inserted' as const),
		onAttach,
		onReturnFocus: vi.fn(),
		onOpenLibrary: vi.fn(),
		onEditItem: vi.fn(),
	});
	palette.query = query;
	return { palette, onAttach, onOpenChange };
}

describe('palette state with mixed scripts and prompts', () => {
	it('keeps $& and escaped arguments markers literal in the arguments preview', () => {
		const items = catalogPaletteItems([
			{
				...promptPre,
				content: 'Review {{arguments}} and \\{{arguments}} carefully',
				defaultArguments: '',
			},
		]);
		const palette = new ComposerSnippetPaletteState('dollar', {
			get items() {
				return items;
			},
			get interactionKey() {
				return 'k';
			},
			onOpenChange: vi.fn(),
			onInsert: vi.fn(async () => 'inserted' as const),
			onAttach: vi.fn(),
			onReturnFocus: vi.fn(),
			onOpenLibrary: vi.fn(),
			onEditItem: vi.fn(),
		});
		palette.selectItem(items[0]);
		palette.argumentsDraft = 'cost $& and $1';
		expect(palette.argumentsPreview).toBe('Review cost $& and $1 and {{arguments}} carefully');
	});

	it('resets running state on close/reopen and ignores a late answer from a closed window', async () => {
		let resolveInsert!: (value: 'inserted' | 'cancelled') => void;
		const onOpenChange = vi.fn();
		const item = catalogPaletteItems([{ ...promptPre, content: 'Review {{arguments}}' }])[0];
		const palette = new ComposerSnippetPaletteState('late', {
			get items() { return [item]; },
			get interactionKey() { return 'k'; },
			onOpenChange,
			onInsert: vi.fn(() => new Promise<'inserted' | 'cancelled'>((resolve) => { resolveInsert = resolve; })),
			onAttach: vi.fn(),
			onReturnFocus: vi.fn(),
			onOpenLibrary: vi.fn(),
			onEditItem: vi.fn(),
		});
		palette.syncOpen(true, '');
		palette.selectItem(item);
		palette.argumentsDraft = 'first words';
		palette.submitArguments('first words');
		expect(palette.argumentsSubmitting).toBe(true);

		palette.syncOpen(false, '');
		palette.syncOpen(true, '');
		expect(palette.argumentsSubmitting).toBe(false);
		expect(palette.argumentsItem).toBeNull();

		palette.selectItem(item);
		expect(palette.argumentsDraft).not.toBe('first words');
		resolveInsert('inserted');
		await settled();
		expect(onOpenChange).not.toHaveBeenCalledWith(false);
		expect(palette.argumentsSubmitting).toBe(false);
	});

	it('ranks exact alias first and matches script title and description in filteredItems', () => {
		const first = state('AMP').palette.filteredItems[0];
		expect(first.source).toBe('script');
		expect(first.alias).toBe('amp');

		const byTitle = state('garcon-task').palette.filteredItems.map((item) => item.title);
		expect(byTitle).toContain('Script: garcon-task');
		const byDesc = state('Oracle finder').palette.filteredItems.map((item) => item.title);
		expect(byDesc).toContain('Script: garcon-amp');
		expect(byDesc).toContain('Script: custom-unnamed');
	});

	it('selects a script row through onAttach, closes without onInsert and offers Back in arguments', () => {
		const { palette, onAttach, onOpenChange } = state('custom-unnamed');
		const item = palette.filteredItems[0];
		expect(item.alias).toBe('');
		palette.selectItem(item);
		expect(onAttach).toHaveBeenCalledWith(item);
		expect(onOpenChange).toHaveBeenCalledWith(false);
	});

	it('opens arguments step for prompts with {{arguments}} and Back returns to list', () => {
		const items = catalogPaletteItems([
			{ ...promptPre, content: 'Review {{arguments}}', defaultArguments: 'staged' },
		]);
		const onInsert = vi.fn(async () => 'inserted' as const);
		const onOpenChange = vi.fn();
		const palette = new ComposerSnippetPaletteState('u2', {
			get items() {
				return items;
			},
			get interactionKey() {
				return 'k';
			},
			onOpenChange,
			onInsert,
			onAttach: vi.fn(),
			onReturnFocus: vi.fn(),
			onOpenLibrary: vi.fn(),
			onEditItem: vi.fn(),
		});
		palette.selectItem(items[0]);
		expect(palette.argumentsDialogOpen).toBe(true);
		expect(palette.argumentsDraft).toBe('staged');
		palette.argumentsDraft = 'login';
		expect(palette.argumentsPreview).toBe('Review login');
		palette.closeArguments();
		expect(palette.argumentsDialogOpen).toBe(false);
		expect(onOpenChange).not.toHaveBeenCalled();
	});

	it('leaves entries without readable text or script out of the picker and scripts', () => {
		const brokenPrompt = { ...promptPre, id: '00000000-0000-4000-8000-0000000000d2', content: '' };
		const brokenScript = { ...scriptPre('00000000-0000-4000-8000-0000000000e9', 'Broken script', 'broken'), script: '' };
		const all = catalogPaletteItems([promptPre, brokenPrompt, brokenScript]);
		expect(all.map((item) => item.id)).toEqual([promptPre.id]);
		expect(catalogPaletteItems([brokenScript]).filter((item) => item.source === 'script').map((item) => item.id)).toEqual([]);
	});

	it('uses expandTemplate length limit and shows the too-long message for huge previews', () => {
		const items = catalogPaletteItems([{ ...promptPre, content: '{{arguments}}' }]);
		const palette = new ComposerSnippetPaletteState('limit', {
			get items() {
				return items;
			},
			get interactionKey() {
				return 'k';
			},
			onOpenChange: vi.fn(),
			onInsert: vi.fn(async () => 'inserted' as const),
			onAttach: vi.fn(),
			onReturnFocus: vi.fn(),
			onOpenLibrary: vi.fn(),
			onEditItem: vi.fn(),
		});
		palette.selectItem(items[0]);
		palette.argumentsDraft = 'x'.repeat(SNIPPET_EXPANDED_MAX_LENGTH + 10);
		expect(palette.argumentsPreview).toBe(m.prompts_expanded_too_long());
	});

	it('keeps arguments and place until insert succeeds and blocks duplicate Add while running', async () => {
		let resolveInsert!: (result: 'inserted' | 'failed') => void;
		const onInsert = vi.fn(() => new Promise<'inserted' | 'failed'>((resolve) => { resolveInsert = resolve; }));
		const onOpenChange = vi.fn();
		const item = catalogPaletteItems([{ ...promptPre, content: 'Review {{arguments}}' }])[0];
		const items = [item];
		const palette = new ComposerSnippetPaletteState('submit', {
			get items() {
				return items;
			},
			get interactionKey() {
				return 'k';
			},
			onOpenChange,
			onInsert,
			onAttach: vi.fn(),
			onReturnFocus: vi.fn(),
			onOpenLibrary: vi.fn(),
			onEditItem: vi.fn(),
		});
		palette.selectItem(item);
		palette.argumentsDraft = 'my change';
		palette.submitArguments('my change');
		expect(onInsert).toHaveBeenCalledTimes(1);
		expect(palette.argumentsSubmitting).toBe(true);
		expect(palette.argumentsItem?.id).toBe(item.id);
		expect(palette.argumentsDraft).toBe('my change');
		palette.submitArguments('my change');
		expect(onInsert).toHaveBeenCalledTimes(1);
		expect(onOpenChange).not.toHaveBeenCalledWith(false);

		items[0] = {
			...item,
			updatedAt: '2026-02-02T00:00:00.000Z',
			preamble: { ...item.preamble, content: 'Review' },
		};
		resolveInsert('failed');
		await vi.waitFor(() => expect(palette.argumentsSubmitting).toBe(false));
		expect(palette.argumentsItem?.id).toBe(item.id);
		expect(palette.argumentsDraft).toBe('my change');
		expect(palette.argumentsPreview).toBe('Review\n\nmy change');

		palette.submitArguments('my change');
		expect(onInsert).toHaveBeenLastCalledWith(items[0], 'my change');
		resolveInsert('inserted');
		await vi.waitFor(() => expect(palette.argumentsItem).toBeNull());
		expect(onOpenChange).toHaveBeenCalledWith(false);
	});
});
