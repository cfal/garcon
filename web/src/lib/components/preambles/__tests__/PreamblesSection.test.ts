import * as refinementApi from '$lib/api/prompt-refinement.js';
import { EditorView } from '@codemirror/view';
import { tick } from 'svelte';
import * as client from '$lib/api/client.js';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import type { PreamblesStore, PreamblesStoreDeps } from '$lib/preambles/preambles-store.svelte';
import {
	PREAMBLE_ERROR_CODES,
	PREAMBLE_FILE_CONTEXT_SEPARATOR,
	type Preamble,
	type PreamblesMutationResponse,
	type PreamblesSnapshot,
} from '$shared/preambles';
import { DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID } from '$shared/agents';
import PreamblesSectionTestHost from './PreamblesSectionTestHost.svelte';
import { globalPreamble } from './preamble-fixtures.js';

const nativeClientWidth = Object.getOwnPropertyDescriptor(
	HTMLElement.prototype,
	'clientWidth',
)!.get!;
Object.defineProperty(HTMLElement.prototype, 'clientWidth', {
	configurable: true,
	get(this: HTMLElement) {
		if (!this.hasAttribute('data-sort-key')) return nativeClientWidth.call(this);
		return 120;
	},
});

function show(entries: Preamble[], deps: PreamblesStoreDeps = {}, revision = 1) {
	render(PreamblesSectionTestHost, { snapshot: { revision, preambles: entries }, deps });
}

function projectPreamble(id: string, title: string, content: string): Preamble {
	return {
		...globalPreamble(id, title, content),
		scope: {
			type: 'project-paths',
			rules: [{ projectPath: '/workspace/project', includeNested: true }],
		},
	};
}

async function sourceEditor(expected?: string): Promise<EditorView> {
	return waitFor(
		() => {
			const element = document.querySelector<HTMLElement>('.cm-content');
			const editor = element && EditorView.findFromDOM(element);
			if (!editor || (expected !== undefined && editor.state.doc.toString() !== expected)) {
				throw new Error('Waiting for source editor');
			}
			return editor;
		},
		{ timeout: 5000 },
	);
}

async function choose(menu: string, item: string) {
	await fireEvent.keyDown(screen.getByRole('button', { name: menu }), { key: 'Enter' });
	await fireEvent.click(await screen.findByRole('menuitem', { name: item }));
}
const settings = () => fireEvent.click(screen.getByRole('tab', { name: 'Settings' }));
const changeTitle = () =>
	fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), { target: { value: 'Revised' } });

describe('PreamblesSection', () => {
	it('keeps a read-only catalog available for inspection until a writable refresh', async () => {
		const entry = globalPreamble('one', 'Notes', 'Keep this text');
		const snapshot = { revision: 1, preambles: [entry], readOnlyReason: 'Disk <full>' };
		const update = vi.fn();
		render(PreamblesSectionTestHost, {
			snapshot,
			deps: { update, get: async () => ({ revision: 2, preambles: [entry] }) },
		});
		expect(screen.getByRole('alert').textContent).toContain("Changes can't be saved. Disk <full>");
		const button = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement;
		expect(button('New').disabled).toBe(true);
		expect(screen.getByRole('switch').hasAttribute('disabled')).toBe(true);
		await fireEvent.keyDown(button('More actions for Notes'), { key: 'Enter' });
		const remove = await screen.findByRole('menuitem', { name: 'Delete Notes' });
		expect(remove.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.keyDown(remove, { key: 'Escape' });
		await fireEvent.click(button('Edit Notes'));
		const editor = await sourceEditor(entry.content);
		expect(editor.state.readOnly).toBe(true);
		expect(screen.getByRole('alert').textContent).toContain("Changes can't be saved. Disk <full>");
		expect(button('Import').disabled).toBe(true);
		expect(button('Save').disabled).toBe(true);
		await fireEvent.click(button('Back to snippets'));
		await fireEvent.click(button('Refresh snippets'));
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
		expect(button('New').disabled).toBe(false);
		expect(update).not.toHaveBeenCalled();
	});

	it('looks up the marked entry in the completed refresh', async () => {
		const pending = Promise.withResolvers<PreamblesSnapshot>();
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [] },
			deps: { get: () => pending.promise },
			onStore: (store) => void store.refresh(),
			onContexts: ({ appShell }) => appShell.openPreambles(undefined, 'one'),
		});
		await tick();
		expect(screen.queryByRole('alert')).toBeNull();
		pending.resolve({ revision: 2, preambles: [globalPreamble('one', 'Notes', 'Fresh')] });
		await sourceEditor('Fresh');
	});

	it('ignores composing Enter and saves default arguments on Command+Enter', async () => {
		const entry = globalPreamble('one', 'Notes', 'Check {{arguments}}');
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: [{ ...entry, defaultArguments: 'draft' }] },
		});
		show([entry], { update });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Notes' }));
		await settings();
		const args = screen.getByRole('textbox', { name: 'Default arguments' });
		await fireEvent.input(args, { target: { value: 'draft' } });
		await fireEvent.keyDown(args, { key: 'Enter', metaKey: true, isComposing: true });
		expect(update).not.toHaveBeenCalled();
		await fireEvent.keyDown(args, { key: 'Enter', metaKey: true });
		await waitFor(() => expect(update).toHaveBeenCalledOnce());
	});

	it('opens a marked prompt directly, edits defaults and returns to the library', async () => {
		const entry = {
			...globalPreamble('one', 'Review', 'Review {{arguments}}'),
			defaultArguments: 'staged',
		};
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [entry] },
			onContexts: ({ appShell }) => appShell.openPreambles(undefined, 'one'),
		});
		await sourceEditor(entry.content);
		await settings();
		expect(screen.getByDisplayValue('staged')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Back to snippets' }));
		expect(screen.getByRole('button', { name: 'Edit Review' })).toBeTruthy();
	});

	it('refines a prompt through the template target and keeps its variables', async () => {
		const refine = vi
			.spyOn(refinementApi, 'refinePrompt')
			.mockResolvedValue({ success: true, refinedPrompt: 'Review {{arguments}}' });
		show([globalPreamble('one', 'Notes', 'Check {{arguments}}')]);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Notes' }));
		await sourceEditor('Check {{arguments}}');
		await fireEvent.click(screen.getByRole('button', { name: 'Refine prompt' }));
		await sourceEditor('Review {{arguments}}');
		expect(refine.mock.calls[0]?.[0]).toEqual({
			draft: 'Check {{arguments}}',
			target: 'snippet-template',
		});
	});

	it('cancels refinement and ignores a late result', async () => {
		const pending = Promise.withResolvers<{ success: true; refinedPrompt: string }>();
		const refine = vi.spyOn(refinementApi, 'refinePrompt').mockReturnValue(pending.promise);
		show([globalPreamble('one', 'Notes', 'Original')]);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Notes' }));
		const editor = await sourceEditor('Original');
		await fireEvent.click(screen.getByRole('button', { name: 'Refine prompt' }));
		expect(editor.state.readOnly).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel prompt refinement' }));
		expect(refine.mock.calls[0]?.[1]?.signal?.aborted).toBe(true);
		pending.resolve({ success: true, refinedPrompt: 'Late' });
		await tick();
		expect(editor.state.doc.toString()).toBe('Original');
		expect(editor.state.readOnly).toBe(false);
	});

	it('keeps the dialog maximized and asks before discarding a draft', async () => {
		show([globalPreamble('one', 'One', 'Text')]);
		const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
		await click('Maximize dialog');
		await click('Edit One');
		expect(screen.getByRole('button', { name: 'Restore dialog' })).toBeTruthy();
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Draft' },
		});
		await click('Back to snippets');
		await click('Keep editing');
		expect(screen.getByDisplayValue('Draft')).toBeTruthy();
		await click('Back to snippets');
		await click('Discard');
		await click('Restore dialog');
		expect(screen.getByRole('button', { name: 'Edit One' })).toBeTruthy();
	});

	it('creates automatic agent and all-tag filters from the catalog editor', async () => {
		const created = globalPreamble('created', 'Filtered conventions', 'Use filtered conventions.');
		const create = vi.fn().mockResolvedValue({
			success: true,
			snapshot: {
				revision: 1,
				preambles: [
					{
						...created,
						agentIds: ['codex'],
						tagFilter: { mode: 'all', tags: ['review-needed', 'web'] },
					},
				],
			},
		});
		show([], { create }, 0);

		await choose('New', 'Text snippet');
		await settings();
		expect(screen.queryByText('Projects')).toBeNull();
		await fireEvent.click(screen.getByRole('switch', { name: 'Automatic in new chats' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Toggle Codex' }));
		expect(screen.queryByText('When I ask for it')).toBeNull();
		expect(screen.getByText('The agent gets it at the start, beside your message.')).toBeTruthy();
		const tagInput = screen.getByRole('combobox', { name: 'Add a tag filter' });
		await fireEvent.input(tagInput, { target: { value: 'Review Needed' } });
		await fireEvent.keyDown(tagInput, { key: 'Enter' });
		expect(screen.queryByRole('radio', { name: 'All of these tags' })).toBeNull();
		await fireEvent.input(tagInput, { target: { value: 'web' } });
		await fireEvent.blur(tagInput);
		expect(screen.queryByRole('radio', { name: 'All of these tags' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'All of these tags' }));
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Filtered conventions' },
		});
		await fireEvent.click(screen.getByRole('tab', { name: 'Text' }));
		(await sourceEditor()).dispatch({ changes: { from: 0, insert: 'Use filtered conventions.' } });
		await tick();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

		expect(create).toHaveBeenCalledWith({
			expectedRevision: 0,
			preamble: {
				enabled: true,
				title: 'Filtered conventions',
				content: 'Use filtered conventions.',
				scope: { type: 'global' },
				agentIds: ['codex'],
				tagFilter: { mode: 'all', tags: ['review-needed', 'web'] },
			},
		});
	});

	it('keeps pending tags until Add, Any or Save and refuses a duplicate', async () => {
		const entry = globalPreamble('one', 'Notes', 'Text');
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: [entry] },
		});
		show([entry], { update });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Notes' }));
		await settings();
		const input = screen.getByRole<HTMLInputElement>('combobox', { name: 'Add a tag filter' });
		const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
		await fireEvent.input(input, { target: { value: '   ' } });
		expect(save.disabled).toBe(true);
		await fireEvent.input(input, { target: { value: 'web' } });
		expect(save.disabled).toBe(false);
		await fireEvent.click(screen.getByRole('button', { name: 'Any tag' }));
		expect(input.value).toBe('');
		expect(save.disabled).toBe(true);
		await fireEvent.input(input, { target: { value: 'web' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await fireEvent.input(input, { target: { value: 'Web' } });
		await fireEvent.click(save);
		expect(screen.getAllByText(/Enter a unique valid tag/)).toBeTruthy();
		expect(update).not.toHaveBeenCalled();
		await fireEvent.input(input, { target: { value: 'Release Ready' } });
		await fireEvent.click(screen.getByRole('tab', { name: 'Text' }));
		await fireEvent.click(save);
		expect(update.mock.calls[0]?.[0].preamble.tagFilter.tags).toEqual(['web', 'release-ready']);
	});

	it('ignores an invalid pending tag when automatic use is switched off', async () => {
		const entry = { ...globalPreamble('one', 'Notes', 'Text'), enabled: false };
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: [{ ...entry, title: 'Revised' }] },
		});
		show([entry], { update });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Notes' }));
		await settings();
		const automatic = screen.getByRole('switch', { name: 'Automatic in new chats' });
		const save = screen.getByRole<HTMLButtonElement>('button', { name: 'Save' });
		await fireEvent.click(automatic);
		await fireEvent.input(screen.getByRole('combobox', { name: 'Add a tag filter' }), {
			target: { value: 'x'.repeat(256) },
		});
		await fireEvent.click(save);
		expect(screen.getAllByText(/Enter a unique valid tag/)).toBeTruthy();
		await fireEvent.click(automatic);
		expect(screen.queryByText(/Enter a unique valid tag/)).toBeNull();
		expect(save.disabled).toBe(true);
		await changeTitle();
		await fireEvent.click(save);
		expect(update.mock.calls[0]?.[0].preamble).toMatchObject({
			enabled: false,
			title: 'Revised',
			tagFilter: { tags: [] },
		});
	});

	it('keeps separator text editable but never automatic', async () => {
		show([
			{
				...globalPreamble('one', 'Manual', 'A' + PREAMBLE_FILE_CONTEXT_SEPARATOR + 'B'),
				enabled: false,
			},
		]);
		expect(screen.getByRole('switch').hasAttribute('disabled')).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Manual' }));
		await settings();
		expect(screen.getByText(/reserved file-context/)).toBeTruthy();
		expect(screen.getByRole('switch').hasAttribute('disabled')).toBe(true);
	});

	it('shows Manual for all calls while a custom text can be switched on', async () => {
		const entry = {
			...globalPreamble('5bdf6aa6-6abe-4e97-8e40-be733a45c340', 'All calls', 'Marker'),
			builtIn: true as const,
			enabled: false,
		};
		let store!: PreamblesStore;
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [entry] },
			onStore: (value: PreamblesStore) => {
				store = value;
			},
		});
		expect(screen.getByText('By hand')).toBeTruthy();
		expect(screen.queryByRole('switch')).toBeNull();
		store.applySnapshot({
			revision: 2,
			preambles: [globalPreamble(entry.id, entry.title, 'Edited')],
		});
		expect(await screen.findByRole('switch')).toBeTruthy();
	});

	it('offers Settings for All calls only after saving a custom copy', async () => {
		const entry = {
			...globalPreamble('5bdf6aa6-6abe-4e97-8e40-be733a45c340', 'All calls', 'Marker'),
			builtIn: true as const,
			enabled: false,
		};
		const custom = globalPreamble(entry.id, entry.title, 'Edited');
		show([entry], {
			update: vi
				.fn()
				.mockResolvedValueOnce({ success: true, snapshot: { revision: 2, preambles: [custom] } })
				.mockResolvedValueOnce({ success: true, snapshot: { revision: 3, preambles: [entry] } }),
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Edit All calls' }));
		const editor = await sourceEditor('Marker');
		expect(screen.getAllByRole('tab')).toHaveLength(1);
		editor.dispatch({ changes: { from: 0, to: 6, insert: 'Edited' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await fireEvent.click(await screen.findByRole('tab', { name: 'Settings' }));
		expect(screen.getByRole('textbox', { name: 'Alias' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('tab', { name: 'Text' }));
		editor.dispatch({ changes: { from: 0, to: 6, insert: entry.content } });
		await settings();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => expect(screen.queryByRole('tab', { name: 'Settings' })).toBeNull());
		expect(screen.getByRole('tab', { name: 'Text' }).getAttribute('aria-selected')).toBe('true');
		expect(screen.queryByRole('textbox', { name: 'Alias' })).toBeNull();
	});

	it('separates phone metadata without a trailing dot when a script has no preview', () => {
		show([{ ...projectPreamble('one', 'Notes', ''), script: 'pass', snippetShortName: 'notes' }]);
		const button = screen.getByRole('button', { name: 'Edit Notes' });
		expect(button.textContent?.trim()).toMatch(/(^|\s)notes · workspace\/project$/);
		expect(button.textContent).not.toContain('/s notes');
	});

	it('shows the plain alias in the library and insertion shortcuts in settings', async () => {
		const entry = { ...globalPreamble('one', 'Notes', 'Text'), snippetShortName: 'review' };
		show([entry]);
		expect(screen.queryByText('/s review')).toBeNull();
		expect(screen.getByRole('button', { name: 'Edit Notes', description: /Alias: review/ })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Notes' }));
		await settings();
		expect(screen.getByText(/\/s review .*;;/)).toBeTruthy();
	});

	it('saves a built-in edit in place and restores the shipped version from the editor', async () => {
		const entry = { ...globalPreamble('one', 'Original', 'Text'), builtIn: true as const };
		const edited = globalPreamble('one', 'Revised', 'Text');
		const update = vi.fn().mockResolvedValue({
			snapshot: {
				revision: 2,
				preambles: [edited],
				restorablePreambles: [{ id: 'one', title: 'Original', deleted: false }],
			},
		});
		const restore = vi.fn().mockResolvedValue({ snapshot: { revision: 3, preambles: [entry] } });
		show([entry], { update, restore });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Original' }));
		const editor = await sourceEditor('Text');
		await changeTitle();
		expect(screen.getByText(/Saving makes this yours/)).toBeTruthy();
		await settings();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await screen.findByText('Saved');
		expect(screen.getByRole('tab', { name: 'Settings' }).getAttribute('aria-selected')).toBe(
			'true',
		);
		expect(await sourceEditor()).toBe(editor);
		await choose('More actions', 'Restore built-in snippets');
		await fireEvent.click(screen.getByRole('checkbox'));
		await fireEvent.click(screen.getByRole('button', { name: 'Restore selected' }));
		await screen.findByDisplayValue('Original');
		expect(restore).toHaveBeenCalledWith({ expectedRevision: 2, ids: ['one'] });
	});

	it('shows shipped source with a Built in mark only on built-in rows', async () => {
		const source = 'preamble(name="Shipped", groups={"default":{"guidance":"Hello"}})';
		const builtIn = {
			...globalPreamble('built', 'Script: example', ''),
			builtIn: true as const,
			script: source,
		};
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 1,
				preambles: [builtIn, globalPreamble('custom', 'Custom', 'Custom text')],
			},
		});

		expect(screen.queryByText('Source')).toBeNull();
		const edit = screen.getByRole('button', {
			name: 'Edit Script: example',
			description: /Built-in/,
		});
		expect(screen.queryByRole('heading', { name: 'Built-in' })).toBeNull();
		expect(document.querySelectorAll('[data-slot="preamble-built-in-pill"]')).toHaveLength(1);
		expect(screen.getByRole('radio', { name: 'Scripts 1' })).toBeTruthy();
		expect(
			screen
				.getAllByRole('article')
				.map((row) => row.querySelector('[data-slot="preamble-row-title"]')?.textContent),
		).toEqual(['Custom', 'Script: example']);
		await fireEvent.click(edit);
		await waitFor(
			() => {
				expect(document.querySelector('.cm-content')?.textContent).toBe(source);
			},
			{ timeout: 5000 },
		);
	});

	it('orders own before built-in without section bars and filters Built in alone and with search', async () => {
		const builtPrompt: Preamble = { ...globalPreamble('bp', 'Shipped prompt', 'Shipped body'), builtIn: true, enabled: false };
		const builtScript: Preamble = { ...globalPreamble('bs', 'Shipped script', ''), builtIn: true, enabled: true, script: 'preamble(name="Shipped")' };
		const ownPrompt: Preamble = { ...globalPreamble('op', 'Own prompt', 'Own body'), enabled: false };
		const ownScript: Preamble = { ...globalPreamble('os', 'Own script', ''), enabled: false, script: 'preamble(name="Own")' };
		const autoOwn: Preamble = { ...globalPreamble('ao', 'Auto own', 'Auto body'), enabled: true };
		const input = [builtPrompt, ownScript, ownPrompt, builtScript, autoOwn];
		show(input);

		const radioValues = Array.from(document.querySelectorAll<HTMLInputElement>('input[type="radio"]')).map((r) => r.value);
		expect(radioValues).toEqual(['all', 'builtin', 'prompt', 'script', 'automatic']);
		const radioLabels = Array.from(document.querySelectorAll('[role="radiogroup"] label')).map((el) => el.textContent?.replace(/\s+/g, ' ').trim());
		expect(radioLabels).toEqual(['All 5', 'Built-in 2', 'Text 3', 'Scripts 2', 'Automatic 2']);
		expect(screen.queryByRole('heading', { name: 'Yours' })).toBeNull();
		expect(screen.queryByRole('heading', { name: 'Built-in' })).toBeNull();
		expect(screen.queryByText('New chats get these in this order')).toBeNull();

		const titles = () => [...document.querySelectorAll('[data-slot="preamble-row-title"]')].map((el) => el.textContent);
		expect(titles()).toEqual(['Own script', 'Own prompt', 'Auto own', 'Shipped prompt', 'Shipped script']);

		const builtinRadio = document.querySelector<HTMLInputElement>('input[type="radio"][value="builtin"]')!;
		await fireEvent.click(builtinRadio);
		await waitFor(() => expect(titles()).toEqual(['Shipped prompt', 'Shipped script']));
		expect(document.querySelectorAll('[data-slot="preamble-built-in-pill"]')).toHaveLength(2);
		expect(screen.queryByText('New chats get these in this order')).toBeNull();

		const search = screen.getByRole('searchbox');
		await fireEvent.input(search, { target: { value: 'Shipped prompt' } });
		await waitFor(() => expect(titles()).toEqual(['Shipped prompt']));
		await fireEvent.input(search, { target: { value: 'Own prompt' } });
		await waitFor(() => expect(titles()).toEqual([]));

		await fireEvent.input(search, { target: { value: '' } });
		const autoRadio = document.querySelector<HTMLInputElement>('input[type="radio"][value="automatic"]')!;
		await fireEvent.click(autoRadio);
		await waitFor(() => expect(titles()).toEqual(['Shipped script', 'Auto own']));
		expect(document.querySelector('[data-slot="preambles-automatic-order"]')?.textContent).toContain('New chats get these in this order');
	});

	it('orders Name, Alias, Automatic, Last modified before the menu', () => {
		const updatedAt = '2025-05-06T07:08:09.000Z';
		show([{ ...globalPreamble('one', 'Notes', 'Body'), snippetShortName: 'rules', updatedAt }]);
		const article = document.querySelector('[data-slot="preamble-row"]')!;
		const time = article.querySelector('time') as HTMLTimeElement;
		expect(time).toBeTruthy();
		expect(time.getAttribute('datetime')).toBe(updatedAt);
		expect(time.getAttribute('title')?.length).toBeGreaterThan(0);
		expect(time.textContent?.trim()).toBeTruthy();
		expect(time.getAttribute('title')).toContain('2025');

		const gridItems = Array.from(article.children).filter((el) => !el.classList.contains('sr-only'));
		const aliasText = screen.getByText('rules', { exact: true });
		const aliasCell = aliasText.parentElement!;
		const timeCell = time.parentElement!;
		const autoCell = article.querySelector(':scope > div')!;
		expect(gridItems).toHaveLength(5);
		expect(gridItems[0]).toBe(article.querySelector(':scope > button'));
		expect(gridItems[1]).toBe(aliasCell);
		expect(gridItems[2]).toBe(autoCell);
		expect(gridItems[3]).toBe(timeCell);
		expect(gridItems[4]?.tagName).toBe('BUTTON');
		expect(aliasCell.textContent?.trim()).toBe('rules');
		expect(aliasText.getAttribute('title')).toBe('rules');

		const timeHeader = document.querySelector('[data-sort-key="updatedAt"]')!;
		const headerRow = timeHeader.parentElement!;
		expect(headerRow.children).toHaveLength(5);
		expect(headerRow.children[0]?.getAttribute('data-sort-key')).toBe('name');
		expect(headerRow.children[1]?.getAttribute('data-sort-key')).toBe('alias');
		expect(headerRow.children[2]?.getAttribute('data-sort-key')).toBe('automatic');
		expect(headerRow.children[3]).toBe(timeHeader);
		const scrollBody = document.querySelector('[data-table-body="preambles-scroll-body"]')!;
		expect(scrollBody.getAttribute('data-slot')).toBe('scroll-area-viewport');
		expect(scrollBody.closest('[data-slot="scroll-area"]')).toBeTruthy();
		expect(scrollBody.contains(article)).toBe(true);
		expect(timeHeader.closest('[data-slot="scroll-area"]')).toBeNull();
	});

	it('sorts by clicking column titles, keeps missing values last and restores own order on third click', async () => {
		localStorage.removeItem(LOCAL_STORAGE_KEYS.preamblesSort);
		const now = Date.now();
		const entries = [
			{
				...globalPreamble('p1', 'Zebra', 'Body'),
				enabled: true,
				snippetShortName: 'zeta',
				updatedAt: new Date(now - 5 * 86_400_000).toISOString(),
			},
			{
				...globalPreamble('p2', 'Alpha', 'Body'),
				enabled: false,
				updatedAt: new Date(now - 2 * 3_600_000).toISOString(),
			},
			{
				...globalPreamble('p3', 'beta', 'Body'),
				enabled: true,
				snippetShortName: 'alpha',
				updatedAt: new Date(now - 20 * 60_000).toISOString(),
			},
		];
		show(entries);

		const titles = () =>
			Array.from(document.querySelectorAll('[data-slot="preamble-row-title"]')).map(
				(el) => el.textContent,
			);
		const clickHeader = async (key: string) => {
			const btn = document.querySelector<HTMLButtonElement>(`[data-sort-key="${key}"] button`)!;
			expect(btn).toBeTruthy();
			await fireEvent.click(btn);
		};
		await waitFor(() => expect(titles()).toEqual(['Zebra', 'Alpha', 'beta']));
		expect(
			Array.from(document.querySelectorAll('[data-slot="sort-header"]')).map(
				(el) => el.textContent,
			),
		).toEqual(['Name', 'Alias', 'Automatic', 'Last modified']);

		await clickHeader('name');
		await waitFor(() => expect(titles()).toEqual(['Alpha', 'beta', 'Zebra']));
		expect(
			document.querySelector('[data-sort-key="name"] button')?.getAttribute('aria-pressed'),
		).toBe('true');
		expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.preamblesSort) ?? 'null')).toEqual({
			key: 'name',
			direction: 'asc',
		});

		await clickHeader('name');
		await waitFor(() => expect(titles()).toEqual(['Zebra', 'beta', 'Alpha']));
		await clickHeader('name');
		await waitFor(() => expect(titles()).toEqual(['Zebra', 'Alpha', 'beta']));
		expect(
			document.querySelector('[data-sort-key="name"] button')?.getAttribute('aria-pressed'),
		).toBe('false');

		await clickHeader('alias');
		await waitFor(() => expect(titles()).toEqual(['beta', 'Zebra', 'Alpha']));
		await clickHeader('alias');
		await waitFor(() => expect(titles()).toEqual(['Zebra', 'beta', 'Alpha']));

		await clickHeader('updatedAt');
		await waitFor(() => expect(titles()).toEqual(['beta', 'Alpha', 'Zebra']));
		const firstTime = document.querySelector('[data-slot="preamble-row"] time')!;
		expect(firstTime.getAttribute('datetime')).toBe(entries[2]!.updatedAt);
		expect(firstTime.textContent).toBe('20 minutes ago');
		expect(firstTime.getAttribute('title')?.length).toBeGreaterThan(0);

		cleanup();
		localStorage.setItem(LOCAL_STORAGE_KEYS.preamblesSort, '{"key":"unknown","direction":"asc"}');
		show(entries);
		await waitFor(() => expect(titles()).toEqual(['Zebra', 'Alpha', 'beta']));
	});

	it('sorts Automatic by the switch state with error entries off and equal values in own order', async () => {
		localStorage.removeItem(LOCAL_STORAGE_KEYS.preamblesSort);
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 1,
				preambles: [
					{ ...globalPreamble('broken', 'Broken', 'Text'), enabled: true },
					{ ...globalPreamble('off', 'Off', 'Text'), enabled: false },
					{ ...globalPreamble('on', 'On', 'Text'), enabled: true },
				],
				textErrors: { broken: 'Missing content.txt' },
			},
		});
		const titles = () =>
			Array.from(document.querySelectorAll('[data-slot="preamble-row-title"]')).map(
				(el) => el.textContent,
			);
		await waitFor(() => expect(titles()).toEqual(['Broken', 'Off', 'On']));
		const automaticBtn = document.querySelector('[data-sort-key="automatic"] button')!;

		await fireEvent.click(automaticBtn);
		await waitFor(() => expect(titles()).toEqual(['On', 'Broken', 'Off']));
		expect(screen.getAllByRole('switch').map((el) => el.getAttribute('aria-checked'))).toEqual([
			'true',
			'false',
			'false',
		]);

		await fireEvent.click(automaticBtn);
		await waitFor(() => expect(titles()).toEqual(['Broken', 'Off', 'On']));
		localStorage.removeItem(LOCAL_STORAGE_KEYS.preamblesSort);
	});

	it('marks only shipped rows as Built-in without duplicating the accessible description', () => {
		const entry = { ...globalPreamble('built-x', 'Built title', 'Body'), builtIn: true as const };
		show([entry, globalPreamble('own-x', 'Own title', 'Body')]);
		const pills = document.querySelectorAll<HTMLElement>('[data-slot="preamble-built-in-pill"]');
		expect(pills.length).toBe(1);
		const pill = pills[0]!;
		expect(pill.getAttribute('aria-hidden')).toBe('true');
		expect(pill.textContent?.trim()).toBe('Built-in');
		expect(pill.closest('article')?.textContent).toContain('Built title');
	});

	it('shows script descriptions and never uses Python as a subtitle', () => {
		show([
			{
				...globalPreamble('one', 'Release', ''),
				script: 'def collect(): pass\npreamble(\n    description="Collect changes",\n)',
			},
			{ ...globalPreamble('two', 'Check', ''), script: 'def check(): pass' },
		]);
		expect(screen.getAllByText('Collect changes').length).toBeGreaterThan(0);
		expect(screen.queryByText(/^def /)).toBeNull();
	});

	it('shows the scoped project paths', () => {
		const single = projectPreamble('single-path', 'Single path', 'Single path body.');
		const multiple: Preamble = {
			...single,
			id: 'paths',
			title: 'Multiple paths',
			scope: {
				type: 'project-paths',
				rules: [
					{ projectPath: '/workspace/first', includeNested: true },
					{ projectPath: '/workspace/second', includeNested: false },
				],
			},
		};
		show([single, multiple]);

		expect(screen.getByTitle('/workspace/project')).toBeTruthy();
		expect(screen.getByTitle('/workspace/first, /workspace/second')).toBeTruthy();
	});

	it('shows a missing text file beside the healthy rows', async () => {
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 2,
				preambles: [
					globalPreamble('broken', 'Broken', ''),
					globalPreamble('ok', 'Healthy', 'Hello'),
				],
				textErrors: { broken: 'Missing content.txt' },
			},
		});
		expect(screen.getByText('Missing content.txt')).toBeTruthy();
		expect(screen.getByText('Healthy')).toBeTruthy();
		expect(screen.queryByText('Manual only')).toBeNull();
		const automatic = screen.getAllByRole('switch') as HTMLButtonElement[];
		expect(automatic.map((toggle) => toggle.disabled)).toEqual([true, false]);
		expect(automatic[0]?.getAttribute('aria-checked')).toBe('false');
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Broken' }));
		await screen.findByRole('heading', { name: 'Edit text or script snippet' });
		expect(screen.getByText('Missing content.txt')).toBeTruthy();
		await settings();
		expect(document.getElementById('preamble-enabled')?.getAttribute('aria-checked')).toBe('true');
	});

	it('names the reason on the row of a script that no longer works', () => {
		const outdated = { ...globalPreamble('old', 'Old team', ''), script: 'removed_call()' };
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 1,
				preambles: [outdated, globalPreamble('text', 'Text', 'Use text.')],
				scriptErrors: { old: 'line 3: Unsupported call removed_call' },
			},
		});

		const errors = document.querySelectorAll('[data-slot="preamble-row-error"]');
		expect(errors).toHaveLength(1);
		expect(errors[0].textContent).toContain('line 3: Unsupported call removed_call');
		expect(errors[0].closest('[data-slot="preamble-row"]')?.textContent).toContain('Old team');
		expect(errors[0].closest('[data-slot="preamble-row"]')?.textContent).toContain(
			'stays off until you edit it',
		);
		expect(screen.queryByText('Manual only')).toBeNull();
		const automatic = screen.getAllByRole('switch') as HTMLButtonElement[];
		expect(automatic.map((toggle) => toggle.disabled)).toEqual([true, false]);
	});

	it('shows filters only for automatic defaults', async () => {
		const filtered: Preamble = {
			...globalPreamble('filtered', 'Filtered conventions', 'Filtered body.'),
			agentIds: ['codex'],
			tagFilter: { mode: 'all', tags: ['review-needed', 'backend'] },
		};
		show([filtered]);

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Filtered conventions' }));
		await settings();
		expect(screen.getByRole('button', { name: 'Toggle Codex' })).toBeTruthy();
		expect(screen.getByText('review-needed')).toBeTruthy();
		for (const name of ['Any agent', 'Any tag']) {
			const any = screen.getByRole('button', { name });
			expect(any.getAttribute('aria-pressed')).toBe('false');
			await fireEvent.click(any);
			expect(any.getAttribute('aria-pressed')).toBe('true');
		}
		expect(screen.queryByText('review-needed')).toBeNull();
		await fireEvent.click(document.getElementById('preamble-enabled')!);
		expect(screen.queryByRole('button', { name: 'Toggle Codex' })).toBeNull();
	});

	it('keeps selected Direct filters visible, hides other Direct agents, and places Direct last', async () => {
		const filtered: Preamble = {
			...globalPreamble('filtered', 'Filtered conventions', 'Filtered body.'),
			agentIds: ['codex', DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID, 'legacy-agent'],
		};
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [filtered] },
			allowDirectChats: false,
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Filtered conventions' }));
		await settings();
		const filters = document.querySelector<HTMLElement>('[data-slot="preamble-agent-filters"]')!;
		const buttons = within(filters).getAllByRole('button');
		expect(buttons.map((button) => button.getAttribute('aria-label'))).toEqual([
			'Any agent',
			'Toggle Claude',
			'Toggle Codex',
			'Toggle legacy-agent',
			'Toggle Direct Chat Completions',
		]);
		expect(screen.queryByRole('button', { name: 'Toggle Direct Responses' })).toBeNull();
		expect(screen.queryByRole('button', { name: 'Toggle Direct Anthropic' })).toBeNull();
		const codex = screen.getByRole('button', { name: 'Toggle Codex' });
		expect(codex.classList.contains('bg-muted')).toBe(true);
		expect(codex.classList.contains('text-xs')).toBe(true);
	});

	it('filters by body and path and disables reordering while filtered', async () => {
		const snapshot: PreamblesSnapshot = {
			revision: 1,
			preambles: [
				globalPreamble('global', 'Global conventions', 'Use the shared defaults.'),
				projectPreamble('path', 'Project conventions', 'Run project checks.'),
				projectPreamble('another', 'More checks', 'Additional tests.'),
			],
		};
		render(PreamblesSectionTestHost, { snapshot });
		const filter = screen.getByRole('searchbox', { name: 'Search snippets' });

		await fireEvent.input(filter, { target: { value: 'project checks' } });
		expect(screen.queryByText('Global conventions')).toBeNull();
		expect(screen.getByText('Project conventions')).toBeTruthy();
		await fireEvent.input(filter, { target: { value: '/WORKSPACE/PROJECT' } });
		expect(screen.getByText('Project conventions')).toBeTruthy();
		await fireEvent.input(filter, { target: { value: 'missing' } });
		expect(screen.getByText('No matching snippets')).toBeTruthy();
		await fireEvent.input(filter, { target: { value: 'project checks' } });
		await fireEvent.click(screen.getByRole('radio', { name: 'Automatic 1' }));
		await fireEvent.keyDown(
			screen.getByRole('button', { name: 'More actions for Project conventions' }),
			{ key: 'Enter' },
		);
		await screen.findByRole('menuitem', { name: 'Delete Project conventions' });
		expect(screen.queryByRole('menuitem', { name: 'Move down' })).toBeNull();
	});

	it('keeps row failures outside the scrolling table', async () => {
		show([globalPreamble('one', 'Notes', 'Check')], {
			update: vi.fn().mockRejectedValue(new Error('Write failed')),
		});
		await fireEvent.click(screen.getByRole('switch'));
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain('Write failed');
		expect(alert.closest('[data-table-body="preambles-scroll-body"]')).toBeNull();
	});

	it('renders one bounded preview for long single-line prompts', () => {
		show([globalPreamble('one', 'Notes', 'x'.repeat(32000))]);
		const row = screen.getByRole('button', { name: 'Edit Notes' });
		expect(row.textContent).toContain('x'.repeat(100));
		expect(row.textContent!.length).toBeLessThan(300);
	});

	it('disables a preamble directly from its catalog row', async () => {
		const enabled = {
			...globalPreamble('global', 'Global conventions', 'Use the shared defaults. {{arguments}}'),
			snippetShortName: 'global_context',
			defaultArguments: 'staged',
		};
		const disabled = { ...enabled, enabled: false };
		const update = vi
			.fn()
			.mockRejectedValueOnce(new Error('offline'))
			.mockResolvedValue({
				success: true,
				snapshot: { revision: 2, preambles: [disabled] },
			});
		show([enabled], { update });

		const toggle = screen.getByRole('switch', { name: 'Exclude Global conventions from defaults' });
		toggle.focus();
		await fireEvent.click(toggle);
		await screen.findByText('offline');
		expect(toggle.getAttribute('aria-checked')).toBe('true');
		expect(document.activeElement).toBe(toggle);
		await fireEvent.click(toggle);

		expect(update).toHaveBeenLastCalledWith({
			expectedRevision: 1,
			id: 'global',
			preamble: {
				enabled: false,
				title: 'Global conventions',
				snippetShortName: 'global_context',
				defaultArguments: 'staged',
				content: 'Use the shared defaults. {{arguments}}',
				scope: { type: 'global' },
				agentIds: [],
				tagFilter: { mode: 'any', tags: [] },
			},
		});

		expect(
			await screen.findByRole('switch', { name: 'Include Global conventions by default' }),
		).toBeTruthy();
	});

	it('marks an alias that another entry has until it is changed', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		show([original, { ...globalPreamble('other', 'Other', 'Text'), snippetShortName: 'review' }]);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await settings();
		const alias = screen.getByRole('textbox', { name: 'Alias' });
		const save = screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		await fireEvent.input(alias, { target: { value: 'review' } });
		expect(alias.getAttribute('aria-invalid')).toBe('true');
		expect(screen.getByRole('alert').textContent).toContain('“review” is already taken');
		expect(save.disabled).toBe(true);
		await fireEvent.input(alias, { target: { value: 'review2' } });
		expect(screen.queryByText(/already taken/)).toBeNull();
		expect(save.disabled).toBe(false);
	});

	it('keeps a short-name conflict editable', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const conflict = new ApiError(409, 'name conflict', 'PREAMBLE_SNIPPET_NAME_CONFLICT');
		const update = vi.fn().mockRejectedValue(conflict);
		show([original], { update });

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await settings();
		const shortName = await screen.findByRole('textbox', {
			name: 'Alias',
		});
		await fireEvent.input(shortName, { target: { value: 'existing' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

		expect(await screen.findByText('The alias “existing” is already taken.')).toBeTruthy();
		await fireEvent.input(shortName, { target: { value: 'available' } });
		expect(screen.queryByText(/already taken/)).toBeNull();
		expect(screen.queryByText(/changed while the editor was open/i)).toBeNull();
		expect((screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(
			false,
		);
	});

	it('keeps the revision of a delayed save when another device has written since', async () => {
		const original = globalPreamble('one', 'Original', 'Text');
		let store!: PreamblesStore;
		const { promise, resolve: finish } = Promise.withResolvers<PreamblesMutationResponse>();
		const update = vi.fn(() => promise);
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { update },
			onStore: (value: PreamblesStore) => {
				store = value;
			},
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Original' }));
		await changeTitle();
		const editor = await sourceEditor();
		await fireEvent.keyDown(editor.contentDOM, { key: 's', ctrlKey: true });
		expect(update).toHaveBeenCalledOnce();
		store.applySnapshot({ revision: 3, preambles: [{ ...original, content: 'Other edit' }] });
		finish({
			success: true,
			snapshot: { revision: 2, preambles: [{ ...original, title: 'Revised' }] },
		});
		await screen.findByRole('button', { name: 'Save' });
		expect(screen.getByText(/changed while the editor was open/i)).toBeTruthy();
		editor.dispatch({ changes: { from: 0, insert: 'more' } });
		await tick();
		await fireEvent.keyDown(editor.contentDOM, { key: 's', ctrlKey: true });
		expect(update).toHaveBeenCalledOnce();
		expect(store.snapshot?.revision).toBe(3);
	});

	it('opens mixed line endings as editable text without dirtying the entry', async () => {
		show([globalPreamble('one', 'Original', 'a\r\nb\nc')]);
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Original' }));
		const editor = await sourceEditor('a\nb\nc');
		expect(editor.state.readOnly).toBe(false);
		expect(screen.getByText('Saved')).toBeTruthy();
		expect(screen.getByRole('textbox', { name: 'Snippet text' })).toBe(editor.contentDOM);
		expect(
			document.getElementById(editor.contentDOM.getAttribute('aria-describedby')!)?.textContent,
		).toContain('Use {{chat_id}} for the chat ID.');
	});

	it('keeps Markdown when the combined limit prevents saving', async () => {
		const error = new ApiError(400, 'Combined limit exceeded', 'PREAMBLE_VALIDATION_FAILED');
		show([], { create: vi.fn().mockRejectedValue(error) }, 0);
		await choose('New', 'Text snippet');
		await changeTitle();
		const editor = await sourceEditor('');
		editor.dispatch({ changes: { from: 0, insert: 'Keep this draft' } });
		await tick();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await screen.findByText(error.message, { exact: false });
		await sourceEditor('Keep this draft');
	});

	it('locks the tools during an import and rejects oversized Markdown before reading it', async () => {
		show([], {}, 0);
		await choose('New', 'Text snippet');
		await sourceEditor('');
		const input = screen.getByLabelText('Import');
		const large = new File(['x'.repeat(100_000)], 'large.md');
		const read = vi.spyOn(large, 'text');
		await fireEvent.change(input, { target: { files: [large] } });
		expect(read).not.toHaveBeenCalled();
		expect(screen.getByRole('alert').textContent).toContain('32,000');
		const { promise, resolve: finish } = Promise.withResolvers<string>();
		const first = new File([], 'first.md');
		vi.spyOn(first, 'text').mockReturnValue(promise);
		await fireEvent.change(input, { target: { files: [first] } });
		const variables = screen.getByRole('button', { name: 'Insert variable' }) as HTMLButtonElement;
		expect(screen.getByRole('button', { name: 'Import' }).hasAttribute('disabled')).toBe(true);
		expect(variables.disabled).toBe(true);
		finish('new\r\ntext\n');
		await sourceEditor('new\ntext\n');
		expect(variables.disabled).toBe(false);
	});

	it('keeps typing during a save and uses the resolved path for the next save', async () => {
		const original = projectPreamble('one', 'Original', 'Text');
		const saved = { ...original, title: 'Revised' };
		const { promise, resolve: finish } = Promise.withResolvers<PreamblesMutationResponse>();
		const update = vi
			.fn()
			.mockReturnValueOnce(promise)
			.mockResolvedValue({
				success: true,
				snapshot: { revision: 3, preambles: [{ ...saved, content: 'Text added' }] },
			});
		show([original], { update });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Original' }));
		await settings();
		const path = screen.getByRole('textbox', { name: 'Project path' });
		await fireEvent.input(path, { target: { value: '/workspace/link' } });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: ' Revised ' },
		});
		await fireEvent.click(screen.getByRole('tab', { name: 'Text' }));
		const editor = await sourceEditor('Text');
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		expect(update.mock.calls[0]?.[0].preamble.scope.rules[0].projectPath).toBe('/workspace/link');
		editor.dispatch({ changes: { from: 4, insert: ' added' } });
		finish({ success: true, snapshot: { revision: 2, preambles: [saved] } });
		await screen.findByRole('button', { name: 'Save' });
		expect(screen.getByText('Unsaved changes')).toBeTruthy();
		expect(editor.state.doc.toString()).toBe('Text added');
		await settings();
		expect(screen.getByDisplayValue('/workspace/project')).toBeTruthy();
		expect(screen.getByDisplayValue('Revised')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await screen.findByText('Saved');
		expect(update.mock.calls[1]?.[0]).toMatchObject({
			expectedRevision: 2,
			preamble: { scope: original.scope, content: 'Text added' },
		});
	});

	const revisionConflict = new ApiError(409, 'Preambles changed', 'PREAMBLE_REVISION_CONFLICT');
	const notFound = new ApiError(404, 'Preamble not found', PREAMBLE_ERROR_CODES.notFound);

	it.each([
		['a revision conflict', revisionConflict, 2, /changed while the editor was open/i],
		['a conflict whose refresh fails', revisionConflict, null, /changed in another session/i],
		['a removal at the same revision', notFound, 1, /"Global conventions" was already removed\./],
	])('keeps the draft and locks only a stale editor after %s', async (_case, error, revision, message) => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const update = vi.fn().mockRejectedValue(error);
		const get = vi.fn(async (): Promise<PreamblesSnapshot> => {
			if (revision === null) throw new Error('refresh unavailable');
			return { revision, preambles: [] };
		});
		show([original], { get, update });

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await changeTitle();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

		expect(await screen.findByText(message)).toBeTruthy();
		const save = await screen.findByRole<HTMLButtonElement>('button', { name: 'Save' });
		expect(save.disabled).toBe(revision !== null);
		expect(screen.getByDisplayValue('Revised')).toBeTruthy();
		await fireEvent.keyDown((await sourceEditor()).contentDOM, { key: 's', ctrlKey: true });
		expect(update).toHaveBeenCalledTimes(revision === null ? 2 : 1);
		expect(update.mock.calls[0]?.[0]).toMatchObject({ expectedRevision: 1 });
	});

	it('disables catalog entry points while a row mutation is pending', async () => {
		const { promise, resolve: resolveReorder } = Promise.withResolvers<PreamblesMutationResponse>();
		const reorder = vi.fn(() => promise);
		const first = { ...globalPreamble('first', 'First conventions', ''), script: 'pass' };
		const second = globalPreamble('second', 'Second conventions', 'Second body.');
		show([first, second], { reorder });

		await fireEvent.click(screen.getByRole('radio', { name: 'Automatic 2' }));
		await choose('More actions for Second conventions', 'Move up');
		await waitFor(() => expect(reorder).toHaveBeenCalledOnce());
		expect((screen.getByRole('button', { name: 'New' }) as HTMLButtonElement).disabled).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Refresh snippets' }) as HTMLButtonElement)
				.disabled,
		).toBe(true);

		const menu = screen.getByRole('button', { name: 'More actions for First conventions' });
		await fireEvent.keyDown(menu, { key: 'Enter' });
		for (const name of ['Edit First conventions', 'Script data', 'Move up', 'Move down']) {
			const item = await screen.findByRole('menuitem', { name });
			expect(item.getAttribute('aria-disabled')).toBe('true');
		}
		await fireEvent.keyDown(menu, { key: 'Escape' });

		resolveReorder({
			success: true,
			snapshot: { revision: 2, preambles: [second, first] },
		});
		await waitFor(() => {
			expect((screen.getByRole('button', { name: 'New' }) as HTMLButtonElement).disabled).toBe(
				false,
			);
		});
	});

	it('associates scope errors with each invalid project path input', async () => {
		const scoped = projectPreamble('path', 'Project conventions', 'Project body.');
		show([scoped]);

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Project conventions' }));
		await settings();
		const pathInput = await screen.findByRole('textbox', { name: 'Project path' });
		await fireEvent.input(pathInput, { target: { value: '' } });
		const error = document.getElementById(pathInput.getAttribute('aria-describedby')!)!;
		expect(screen.getByRole('alert').textContent).toContain('Add at least one project path.');

		expect(pathInput.getAttribute('aria-invalid')).toBe('true');
		expect(error.textContent).toContain('at least one');
	});

	it('associates mixed blank and duplicate paths with their specific errors', async () => {
		const scoped = {
			...projectPreamble('path', 'Project conventions', 'Project body.'),
			scope: {
				type: 'project-paths' as const,
				rules: [
					{ projectPath: '/workspace/first', includeNested: false },
					{ projectPath: '/workspace/second', includeNested: false },
					{ projectPath: '/workspace/third', includeNested: false },
				],
			},
		};
		show([scoped]);

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Project conventions' }));
		await settings();
		const pathInputs = await screen.findAllByRole('textbox', { name: 'Project path' });
		await fireEvent.input(pathInputs[0]!, { target: { value: '' } });
		await fireEvent.input(pathInputs[1]!, { target: { value: '/workspace/duplicate' } });
		await fireEvent.input(pathInputs[2]!, { target: { value: '/workspace/duplicate' } });

		const descriptions = pathInputs.map(
			(input) => document.getElementById(input.getAttribute('aria-describedby') ?? '')?.textContent,
		);
		expect(descriptions[0]).toContain('at least one');
		expect(descriptions[1]).toContain('unique');
		expect(descriptions[2]).toContain('unique');
	});

	it('rejects removing a preamble after a concurrent update and retries at the refreshed revision', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const updated = { ...original, title: 'Renamed externally' };
		const conflict = new ApiError(409, 'Preambles changed', 'PREAMBLE_REVISION_CONFLICT');
		const remove = vi
			.fn()
			.mockRejectedValueOnce(conflict)
			.mockResolvedValueOnce({ success: true, snapshot: { revision: 2, preambles: [] } });
		const get = vi.fn().mockResolvedValue({ revision: 2, preambles: [updated] });
		show([original], { get, remove });

		await choose('More actions for Global conventions', 'Delete Global conventions');
		await fireEvent.click(await screen.findByRole('button', { name: 'Delete' }));

		expect(remove).toHaveBeenNthCalledWith(1, { expectedRevision: 1, id: 'global' });
		expect(await screen.findByText(/Preambles changed/)).toBeTruthy();
		expect(screen.getByRole('dialog', { name: 'Delete entry' }).isConnected).toBe(true);
		expect(screen.getByText('Delete "Renamed externally"? This cannot be undone.')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Delete' }));
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Delete entry' })).toBeNull());
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByRole('button', { name: 'New' })),
		);
		expect(remove).toHaveBeenNthCalledWith(2, { expectedRevision: 2, id: 'global' });
	});

	it.each([
		['a revision conflict', revisionConflict, 2],
		['a missing preamble at the same revision', notFound, 1],
	])('reports that the preamble was already removed after %s', async (_case, error, revision) => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const remove = vi.fn().mockRejectedValue(error);
		const get = vi.fn().mockResolvedValue({ revision, preambles: [] });
		show([original], { get, remove });

		await choose('More actions for Global conventions', 'Delete Global conventions');
		await fireEvent.click(await screen.findByRole('button', { name: 'Delete' }));

		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Delete entry' })).toBeNull());
		expect(await screen.findByText('"Global conventions" was already removed.')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Edit Global conventions' })).toBeNull();
		expect(remove).toHaveBeenCalledOnce();
		expect(get).toHaveBeenCalledOnce();
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByRole('button', { name: 'New' })),
		);
	});

	it('saves the visible editor even when an earlier Edit request completes late', async () => {
		const a = globalPreamble('a', 'Alpha', 'First text');
		const b = globalPreamble('b', 'Beta', 'Second text');
		const reload = Promise.withResolvers<PreamblesSnapshot>();
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 3, preambles: [a, { ...b, title: 'Edited Beta' }] },
		});
		let done!: Promise<void>;
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [a, b] },
			deps: { get: () => reload.promise, update },
			onStore: (store) => {
				done = store.refreshInBackground();
			},
			onContexts: ({ appShell }) => appShell.openPreambles(undefined, 'a'),
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Beta' }));
		const title = screen.getByRole('textbox', { name: 'Title' });
		await fireEvent.input(title, { target: { value: 'Edited Beta' } });
		reload.resolve({ revision: 2, preambles: [a, b] });
		await done;
		await tick();
		expect(screen.getByDisplayValue('Edited Beta')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => expect(update).toHaveBeenCalledOnce());
		expect(update.mock.calls[0]?.[0]).toMatchObject({
			id: 'b',
			expectedRevision: 2,
			preamble: { title: 'Edited Beta', content: 'Second text' },
		});
	});

	it('keeps a draft savable while the catalog refreshes and when only other entries change', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const other = globalPreamble('other', 'Other', 'Other text.');
		const refresh = Promise.withResolvers<PreamblesSnapshot>();
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 3, preambles: [{ ...original, title: 'Revised' }, other] },
		});
		let store!: PreamblesStore;
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get: () => refresh.promise, update },
			onStore: (value: PreamblesStore) => {
				store = value;
			},
		});
		const refreshing = store.refresh();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await changeTitle();
		const save = screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		expect(save.disabled).toBe(false);

		refresh.resolve({ revision: 2, preambles: [original, other] });
		await refreshing;
		expect(save.disabled).toBe(false);
		expect(screen.queryByRole('alert')).toBeNull();
		await fireEvent.click(save);
		expect(update.mock.calls[0]?.[0]).toMatchObject({
			expectedRevision: 2,
			preamble: { title: 'Revised' },
		});
		await screen.findByText('Saved');

		await changeTitle();
		store.applySnapshot({ revision: 4, preambles: [other] });
		await screen.findByText(/changed while the editor was open/i);
		expect(save.disabled).toBe(true);
	});
});

describe('Python preamble editor', () => {
	const source = [
		'def report(body): return body',
		'preamble(name="Shared", groups={',
		'    "default": {"guidance": "Lead"},',
		'    "member": {"guidance": "Assist", "exports": [report]},',
		'})',
		'',
	].join('\n');
	const preview = {
		name: 'Shared',
		groups: {
			default: { guidance: 'Lead', signatures: [], exports: [] },
			member: { guidance: 'Assist', signatures: ['report(body)'], exports: ['report'] },
		},
	};

	afterEach(() => {
		vi.restoreAllMocks();
	});

	async function importSource(): Promise<EditorView> {
		await fireEvent.change(screen.getByLabelText('Import'), {
			target: { files: [new File([source], 'shared.py', { type: 'text/x-python' })] },
		});
		return sourceEditor(source);
	}

	it('drops a late preview and keeps the source across tabs and export', async () => {
		const { promise, reject } = Promise.withResolvers<never>();
		const post = vi
			.spyOn(client, 'apiPost')
			.mockImplementation(async (_, body) =>
				(body as { script: string }).script === source ? promise : preview,
			);
		show([], {}, 0);
		await choose('New', 'Script snippet');
		const editor = await importSource();
		await waitFor(() =>
			expect(post).toHaveBeenCalledWith(
				'/api/v1/preambles/preview',
				{ script: source },
				expect.anything(),
			),
		);
		const edited = source + '# edited\n';
		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: edited } });
		await screen.findByText('No problems');
		reject(new ApiError(400, 'Obsolete error', 'PREAMBLE_VALIDATION_FAILED'));
		await tick();
		await fireEvent.click(screen.getByRole('tab', { name: 'Groups' }));
		expect(screen.getByText('Lead')).toBeTruthy();
		expect(screen.getByText('report(body)')).toBeTruthy();
		expect(screen.queryByText('Obsolete error')).toBeNull();
		await fireEvent.click(screen.getByRole('tab', { name: 'Code' }));
		expect(await sourceEditor(edited)).toBe(editor);
		const url = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:shared');
		let filename = '';
		vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
			this: HTMLAnchorElement,
		) {
			filename = this.download;
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Export' }));
		expect(filename).toBe('shared.py');
		const file = url.mock.calls[0]![0] as Blob;
		expect(file.type).toBe('text/x-python');
		expect(await file.text()).toBe(edited);
	});

	it('finishes checking a submitted script after the editor changes', async () => {
		const { promise, reject } = Promise.withResolvers<never>();
		const post = vi
			.spyOn(client, 'apiPost')
			.mockImplementation(async (_, body) =>
				(body as { script: string }).script === ']' + source ? promise : preview,
			);
		const update = vi.fn();
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 1,
				preambles: [{ ...globalPreamble('one', 'Script', ''), script: source }],
			},
			deps: { update },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Script' }));
		const editor = await sourceEditor(source);
		editor.dispatch({ changes: { from: 0, insert: ']' } });
		await tick();
		await fireEvent.keyDown(editor.contentDOM, { key: 's', ctrlKey: true });
		editor.dispatch({ changes: { from: 0, to: 1 } });
		await tick();
		expect(post).toHaveBeenCalledWith(
			'/api/v1/preambles/preview',
			{ script: ']' + source },
			expect.anything(),
		);
		reject(new ApiError(400, 'Invalid delimiter', 'PREAMBLE_VALIDATION_FAILED'));
		await screen.findByText('No problems');
		expect(update).not.toHaveBeenCalled();
		expect(screen.queryByText('Invalid delimiter')).toBeNull();
	});

	it('saves even when a background check failed offline', async () => {
		const post = vi
			.spyOn(client, 'apiPost')
			.mockRejectedValueOnce(new Error('Offline'))
			.mockResolvedValue(preview);
		const entry = { ...globalPreamble('one', 'Script', ''), script: source };
		const update = vi.fn().mockResolvedValue({
			snapshot: { revision: 2, preambles: [{ ...entry, title: 'Revised' }] },
		});
		show([entry], { update });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Script' }));
		await changeTitle();
		await waitFor(() =>
			expect(post).toHaveBeenCalledWith(
				'/api/v1/preambles/preview',
				{ script: source },
				expect.anything(),
			),
		);
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await screen.findByText('Saved');
		expect(update).toHaveBeenCalledOnce();
		expect(screen.queryByText('Offline')).toBeNull();
	});

	it.each(['switch off', 'shorten'])('can %s a script over the combined limit', async (action) => {
		const original = source.replace('Lead', 'Longer guidance');
		const installed = { ...globalPreamble('example', 'Example', ''), script: original };
		const reason = 'The combined preamble text is too long.';
		const enabled = action === 'shorten';
		const script = enabled ? source : original;
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: [{ ...installed, enabled, script }] },
		});
		vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [installed], textErrors: { example: reason } },
			deps: { update },
		});
		expect(screen.getByText(reason)).toBeTruthy();
		expect(screen.queryByText(/stays off until you edit it/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Example' }));
		const editor = await sourceEditor(original);
		if (enabled) {
			editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: script } });
			await tick();
		} else {
			await settings();
			await fireEvent.click(document.getElementById('preamble-enabled')!);
		}
		await screen.findByText('No problems');
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
		await waitFor(() => expect(update).toHaveBeenCalledOnce());
		expect(update.mock.calls[0]?.[0]).toMatchObject({ preamble: { enabled, script } });
		await waitFor(() => expect(screen.queryByText(reason)).toBeNull());
	});

	it.each([
		['preview', 'Missing preamble() declaration', 'value = 1\n'],
		['create', 'Combined limit exceeded', source + '# extra text'],
	])('keeps a script refused during %s and saves a correction', async (step, message, draft) => {
		const error = new ApiError(400, message, 'PREAMBLE_VALIDATION_FAILED');
		const post = vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		const create = vi.fn().mockResolvedValue({
			success: true,
			snapshot: {
				revision: 1,
				preambles: [
					{ ...globalPreamble('created', 'Mistaken script', ''), enabled: false, script: source },
				],
			},
		});
		if (step === 'preview') post.mockRejectedValueOnce(error);
		else create.mockRejectedValueOnce(error);
		show([], { create }, 0);
		await choose('New', 'Script snippet');
		const editor = await sourceEditor('');
		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: draft } });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Mistaken script' },
		});
		const save = screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		await tick();
		await fireEvent.keyDown(editor.contentDOM, { key: 's', ctrlKey: true });
		await screen.findByText(message, { exact: false });
		expect(save.disabled).toBe(false);
		expect(create).toHaveBeenCalledTimes(step === 'preview' ? 0 : 1);
		create.mockClear();
		expect(post).toHaveBeenCalledTimes(1);
		expect(editor.state.doc.toString()).toBe(draft);
		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: source } });
		await tick();
		await waitFor(() => expect(save.disabled).toBe(false));
		await fireEvent.click(save);

		await waitFor(() => expect(create).toHaveBeenCalledTimes(1));
		expect(create).toHaveBeenCalledWith({
			expectedRevision: 0,
			preamble: {
				title: 'Mistaken script',
				content: '',
				enabled: false,
				script: source,
				scope: { type: 'global' },
				agentIds: [],
				tagFilter: { mode: 'any', tags: [] },
			},
		});
		expect(post).toHaveBeenCalledTimes(2);
		expect(post.mock.calls.at(-1)?.slice(0, 2)).toEqual([
			'/api/v1/preambles/preview',
			{ script: source },
		]);
		await waitFor(() =>
			expect(screen.queryByRole('heading', { name: 'New text or script snippet' })).toBeNull(),
		);
	});
});
