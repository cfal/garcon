import { settled } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import type { Preamble } from '$shared/preambles';
import { ComposerSnippetPaletteState } from '../composer-snippet-palette-state.svelte.js';
import type { SnippetInsertionHandler } from '$lib/chat/composer/snippet-insertion.js';
import { catalogPaletteItems, type PaletteItem } from '$lib/snippets/selectable-snippet';
import { SNIPPET_EXPANDED_MAX_LENGTH } from '$shared/snippets';
import * as m from '$lib/paraglide/messages.js';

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

function paletteFor(
	items: readonly PaletteItem[],
	onInsert: SnippetInsertionHandler = () => 'inserted',
) {
	return new ComposerSnippetPaletteState('uid', {
		items,
		onOpenChange: vi.fn(),
		onInsert,
		onAttach: vi.fn(),
		onReturnFocus: vi.fn(),
		onOpenLibrary: vi.fn(),
	});
}

describe('palette argument preview and submission', () => {
	it('keeps $& and escaped arguments markers literal in the arguments preview', () => {
		const items = catalogPaletteItems([
			{
				...promptPre,
				content: 'Review {{arguments}} and \\{{arguments}} carefully',
				defaultArguments: '',
			},
		]);
		const palette = paletteFor(items);
		palette.selectItem(items[0]);
		palette.argumentsDraft = 'cost $& and $1';
		expect(palette.argumentsPreview).toBe('Review cost $& and $1 and {{arguments}} carefully');
	});

	it('resets running state on close/reopen and ignores a late answer from a closed window', async () => {
		let resolveInsert!: (value: 'inserted' | 'cancelled') => void;
		const item = catalogPaletteItems([{ ...promptPre, content: 'Review {{arguments}}' }])[0];
		const palette = paletteFor([item], () => new Promise((resolve) => { resolveInsert = resolve; }));
		palette.syncOpen(true, '');
		palette.selectItem(item);
		palette.argumentsDraft = 'first words';
		void palette.submitArguments('first words');
		expect(palette.argumentsSubmitting).toBe(true);

		palette.syncOpen(false, '');
		palette.syncOpen(true, '');
		expect(palette.argumentsSubmitting).toBe(false);
		expect(palette.argumentsItem).toBeNull();

		palette.selectItem(item);
		expect(palette.argumentsDraft).not.toBe('first words');
		resolveInsert('inserted');
		await settled();
		expect(palette.argumentsItem?.id).toBe(item.id);
		expect(palette.argumentsSubmitting).toBe(false);
	});

	it('uses expandTemplate length limit and shows the too-long message for huge previews', () => {
		const items = catalogPaletteItems([{ ...promptPre, content: '{{arguments}}' }]);
		const palette = paletteFor(items);
		palette.selectItem(items[0]);
		palette.argumentsDraft = 'x'.repeat(SNIPPET_EXPANDED_MAX_LENGTH + 10);
		expect(palette.argumentsPreview).toBe(m.prompts_expanded_too_long());
	});
});
