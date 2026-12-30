import { render, waitFor } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import type { PreamblesSnapshot } from '$shared/preambles';
import PreambleNoticeRow from '../../chat/transcript/rows/PreambleNoticeRow.svelte';
import { globalPreamble } from './preamble-fixtures.js';
import PreambleKindPillsTestHost from './PreambleKindPillsTestHost.svelte';

const ALL_CALLS_ID = '5bdf6aa6-6abe-4e97-8e40-be733a45c340';
const catalog = [
	{ ...globalPreamble('script', 'Script rules', ''), script: 'return 1' },
	globalPreamble('text', 'Text rules', 'Write tests first'),
	{ ...globalPreamble(ALL_CALLS_ID, 'Script: all calls', ''), builtIn: true as const },
];
const items = [
	{ id: 'script:member', title: 'Script rules' },
	{ id: 'text', title: 'Text rules' },
	{ id: ALL_CALLS_ID, title: 'Script: all calls' },
	{ id: 'deleted', title: 'Deleted rules' },
];

const icons = (container: HTMLElement, slot: string) =>
	[...container.querySelectorAll(`[data-slot="${slot}"]`)].map((pill) =>
		pill.querySelector('svg.lucide-code')
			? 'script'
			: pill.querySelector('svg.lucide-file-text')
				? 'text'
				: null,
	);

it('loads the catalog once for all pills and shows the same kinds as the list', async () => {
	const pending = Promise.withResolvers<PreamblesSnapshot>();
	const load = vi.fn(() => pending.promise);
	const { container, component } = render(PreambleKindPillsTestHost, { items, load });
	await waitFor(() => expect(load).toHaveBeenCalled());
	expect(icons(container, 'preamble-application-title')).toEqual([null, null, null, null]);

	pending.resolve({ revision: 1, preambles: catalog });
	await waitFor(() =>
		expect(icons(container, 'preamble-row')).toEqual(['script', 'text', 'script']),
	);
	for (const slot of [
		'preamble-application-title',
		'preamble-selection-changed-title',
		'new-chat-preamble-pill',
	]) {
		expect(icons(container, slot)).toEqual(['script', 'text', 'script', null]);
	}
	expect(load).toHaveBeenCalledOnce();

	const title = container.querySelector('[data-slot="preamble-application-title"]')!;
	component.store.applySnapshot({ revision: 2, preambles: catalog.slice(1) });
	await waitFor(() => expect(title.querySelector('svg')).toBeNull());
	expect(title.isConnected).toBe(true);
	expect(title.textContent).toContain('Script rules');
});

it('shows no icon without a preamble store', () => {
	const { container } = render(PreambleNoticeRow, {
		detail: { type: 'preamble-application', preambles: items },
	});
	expect(icons(container, 'preamble-application-title')).toEqual([null, null, null, null]);
});

it('does not load the catalog again after a failure', async () => {
	const load = vi.fn().mockRejectedValue(new Error('catalog unavailable'));
	const { findByText, rerender } = render(PreambleKindPillsTestHost, { items, load });
	await findByText('catalog unavailable');
	await rerender({ items: [...items, { id: 'another', title: 'Another' }], load });
	expect(load).toHaveBeenCalledOnce();
});
