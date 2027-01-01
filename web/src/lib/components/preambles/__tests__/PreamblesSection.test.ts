import { EditorView } from '@codemirror/view';
import { tick } from 'svelte';
import * as client from '$lib/api/client.js';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import type { PreamblesStore, PreamblesStoreDeps } from '$lib/preambles/preambles-store.svelte';
import {
	PREAMBLE_ERROR_CODES,
	type Preamble,
	type PreamblesMutationResponse,
	type PreamblesSnapshot,
} from '$shared/preambles';
import { DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID } from '$shared/agents';
import PreamblesSectionTestHost from './PreamblesSectionTestHost.svelte';
import { globalPreamble } from './preamble-fixtures.js';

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
	it('keeps the dialog maximized and asks before discarding a draft', async () => {
		show([globalPreamble('one', 'One', 'Text')]);
		const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
		await click('Maximize dialog');
		await click('Edit One');
		expect(screen.getByRole('button', { name: 'Restore dialog' })).toBeTruthy();
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Draft' },
		});
		await click('Back to preambles');
		await click('Keep editing');
		expect(screen.getByDisplayValue('Draft')).toBeTruthy();
		await click('Back to preambles');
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
						tagFilter: { mode: 'all', tags: ['review-needed'] },
					},
				],
			},
		});
		show([], { create }, 0);

		await choose('New', 'Markdown');
		await settings();
		await fireEvent.click(screen.getByRole('button', { name: 'Toggle Codex' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'All of these tags' }));
		const tagInput = screen.getByRole('combobox', { name: 'Add a preamble tag filter' });
		await fireEvent.input(tagInput, { target: { value: 'Review Needed' } });
		await fireEvent.keyDown(tagInput, { key: 'Enter' });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Filtered conventions' },
		});
		await fireEvent.click(screen.getByRole('tab', { name: 'Editor' }));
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
				tagFilter: { mode: 'all', tags: ['review-needed'] },
			},
		});
	});

	it('shows Manual for all calls while a custom text can be switched on', async () => {
		const entry = {
			...globalPreamble('5bdf6aa6-6abe-4e97-8e40-be733a45c340', 'Script: all calls', 'Marker'),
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
		expect(screen.getByText('Manual')).toBeTruthy();
		expect(screen.queryByRole('switch')).toBeNull();
		store.applySnapshot({
			revision: 2,
			preambles: [globalPreamble(entry.id, entry.title, 'Edited')],
		});
		expect(await screen.findByRole('switch')).toBeTruthy();
	});

	it('shows both insertion shortcuts for a short name without prefixing the name', async () => {
		const entry = { ...globalPreamble('one', 'Notes', 'Text'), snippetShortName: 'review' };
		show([entry]);
		const tip = screen.getByTitle(/\/s review to insert this text/);
		expect(tip.textContent).toBe('review');
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Notes' }));
		await settings();
		expect(screen.getByText(/\/s review to insert this text/)).toBeTruthy();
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
		await choose('More actions', 'Restore built-in preambles');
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
			description: /Built in/,
		});
		expect(document.querySelectorAll('[data-slot="preamble-built-in"]')).toHaveLength(1);
		expect(within(edit).getByText('Built in')).toBeTruthy();
		expect(screen.getByRole('radio', { name: 'Built in' })).toBeTruthy();
		await fireEvent.click(edit);
		await waitFor(
			() => {
				expect(document.querySelector('.cm-content')?.textContent).toBe(source);
			},
			{ timeout: 5000 },
		);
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
		await screen.findByRole('heading', { name: 'Edit Preamble' });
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
		const filter = screen.getByRole('searchbox', { name: 'Filter preambles' });

		await fireEvent.input(filter, { target: { value: 'project checks' } });
		expect(screen.queryByText('Global conventions')).toBeNull();
		expect(screen.getByText('Project conventions')).toBeTruthy();
		await fireEvent.input(filter, { target: { value: '/WORKSPACE/PROJECT' } });
		expect(screen.getByText('Project conventions')).toBeTruthy();
		await fireEvent.input(filter, { target: { value: 'missing' } });
		expect(screen.getByText('No matching preambles')).toBeTruthy();
		await fireEvent.input(filter, { target: { value: '' } });
		await fireEvent.click(screen.getByRole('radio', { name: 'Project' }));
		await fireEvent.keyDown(
			screen.getByRole('button', { name: 'More actions for Project conventions' }),
			{ key: 'Enter' },
		);
		expect(
			(await screen.findByRole('menuitem', { name: 'Move down' })).getAttribute('aria-disabled'),
		).toBe('true');
	});

	it('disables a preamble directly from its catalog row', async () => {
		const enabled = {
			...globalPreamble('global', 'Global conventions', 'Use the shared defaults.'),
			snippetShortName: 'global_context',
		};
		const disabled = { ...enabled, enabled: false };
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: [disabled] },
		});
		show([enabled], { update });

		await fireEvent.click(
			screen.getByRole('switch', { name: 'Exclude Global conventions from defaults' }),
		);

		expect(update).toHaveBeenCalledWith({
			expectedRevision: 1,
			id: 'global',
			preamble: {
				enabled: false,
				title: 'Global conventions',
				snippetShortName: 'global_context',
				content: 'Use the shared defaults.',
				scope: { type: 'global' },
				agentIds: [],
				tagFilter: { mode: 'any', tags: [] },
			},
		});

		expect(
			await screen.findByRole('switch', { name: 'Include Global conventions by default' }),
		).toBeTruthy();
	});

	it('keeps a short-name conflict editable', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const conflict = new ApiError(409, 'name conflict', 'PREAMBLE_SNIPPET_NAME_CONFLICT');
		const update = vi.fn().mockRejectedValue(conflict);
		show([original], { update });

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await settings();
		const shortName = await screen.findByRole('textbox', {
			name: 'Alias (optional)',
		});
		await fireEvent.input(shortName, { target: { value: 'existing' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save' }));

		expect(await screen.findByText(/name conflict/i)).toBeTruthy();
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
		expect(screen.getByRole('textbox', { name: 'Preamble text' })).toBe(editor.contentDOM);
		expect(
			document.getElementById(editor.contentDOM.getAttribute('aria-describedby')!)?.textContent,
		).toContain('Use {{chat_id}} for the chat receiving this preamble.');
	});

	it('keeps Markdown when the combined limit prevents saving', async () => {
		const error = new ApiError(400, 'Combined limit exceeded', 'PREAMBLE_VALIDATION_FAILED');
		show([], { create: vi.fn().mockRejectedValue(error) }, 0);
		await choose('New', 'Markdown');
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
		await choose('New', 'Markdown');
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
		await fireEvent.click(screen.getByRole('tab', { name: 'Editor' }));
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
		[
			'a conflict whose refresh fails',
			revisionConflict,
			null,
			/changed while the editor was open/i,
		],
		['a removal at the same revision', notFound, 1, /"Global conventions" was already removed\./],
	])('locks the editor after %s', async (_case, error, revision, message) => {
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
		expect(save.disabled).toBe(true);
		await fireEvent.keyDown((await sourceEditor()).contentDOM, { key: 's', ctrlKey: true });
		expect(update).toHaveBeenCalledOnce();
		expect(update.mock.calls[0]?.[0]).toMatchObject({ expectedRevision: 1 });
		expect(get).toHaveBeenCalledOnce();
	});

	it('disables catalog entry points while a row mutation is pending', async () => {
		const { promise, resolve: resolveReorder } = Promise.withResolvers<PreamblesMutationResponse>();
		const reorder = vi.fn(() => promise);
		const first = globalPreamble('first', 'First conventions', 'First body.');
		const second = globalPreamble('second', 'Second conventions', 'Second body.');
		show([first, second], { reorder });

		await choose('More actions for Second conventions', 'Move up');
		await waitFor(() => expect(reorder).toHaveBeenCalledOnce());
		expect((screen.getByRole('button', { name: 'New' }) as HTMLButtonElement).disabled).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Refresh preambles' }) as HTMLButtonElement).disabled,
		).toBe(true);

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

		await choose('More actions for Global conventions', 'Remove preamble');
		await fireEvent.click(await screen.findByRole('button', { name: 'Remove preamble' }));

		expect(remove).toHaveBeenNthCalledWith(1, { expectedRevision: 1, id: 'global' });
		expect(await screen.findByText(/Preambles changed/)).toBeTruthy();
		expect(screen.getByRole('dialog', { name: 'Remove Preamble' }).isConnected).toBe(true);
		expect(screen.getByText('Remove "Renamed externally"? This cannot be undone.')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Remove preamble' }));
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Remove Preamble' })).toBeNull(),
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

		await choose('More actions for Global conventions', 'Remove preamble');
		await fireEvent.click(await screen.findByRole('button', { name: 'Remove preamble' }));

		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Remove Preamble' })).toBeNull(),
		);
		expect(await screen.findByText('"Global conventions" was already removed.')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Edit Global conventions' })).toBeNull();
		expect(remove).toHaveBeenCalledOnce();
		expect(get).toHaveBeenCalledOnce();
	});

	it('blocks edit saves and delete confirmations while preambles are refreshing', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const edit = Promise.withResolvers<PreamblesSnapshot>();
		const removal = Promise.withResolvers<PreamblesSnapshot>();
		const get = vi.fn().mockReturnValueOnce(edit.promise).mockReturnValueOnce(removal.promise);
		const update = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: [original] },
		});
		const remove = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: [] },
		});
		let store!: PreamblesStore;
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get, update, remove },
			onStore: (value: PreamblesStore) => {
				store = value;
			},
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await changeTitle();
		const contentInput = (await sourceEditor()).contentDOM;
		const pendingEditRefresh = store.refresh();
		const saveButton = screen.getByRole('button', { name: 'Save' }) as HTMLButtonElement;
		await waitFor(() => expect(saveButton.disabled).toBe(true));

		await fireEvent.keyDown(contentInput, { key: 's', ctrlKey: true });
		expect(update).not.toHaveBeenCalled();

		edit.resolve({ revision: 1, preambles: [original] });
		await pendingEditRefresh;
		await waitFor(() => expect(saveButton.disabled).toBe(false));
		await fireEvent.click(screen.getByRole('button', { name: 'Back to preambles' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Discard' }));
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Edit Preamble' })).toBeNull());

		await choose('More actions for Global conventions', 'Remove preamble');
		const pendingRemoveRefresh = store.refresh();
		const removeButton = (await screen.findByRole('button', {
			name: 'Remove preamble',
		})) as HTMLButtonElement;
		await waitFor(() => expect(removeButton.disabled).toBe(true));

		removal.resolve({ revision: 1, preambles: [original] });
		await pendingRemoveRefresh;
		await waitFor(() => expect(removeButton.disabled).toBe(false));
		await fireEvent.click(removeButton);
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Remove Preamble' })).toBeNull(),
		);
		expect(remove).toHaveBeenCalledWith({ expectedRevision: 1, id: 'global' });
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
		await fireEvent.change(screen.getByLabelText('Import .py'), {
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
		await choose('New', 'Python');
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
		await fireEvent.click(screen.getByRole('tab', { name: /Preview groups/ }));
		expect(screen.getByText('Lead')).toBeTruthy();
		expect(screen.getByText('report(body)')).toBeTruthy();
		expect(screen.queryByText('Obsolete error')).toBeNull();
		await fireEvent.click(screen.getByRole('tab', { name: 'Editor' }));
		expect(await sourceEditor(edited)).toBe(editor);
		const url = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:shared');
		let filename = '';
		vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
			this: HTMLAnchorElement,
		) {
			filename = this.download;
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Export .py' }));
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
		await choose('New', 'Python');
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
		await waitFor(() => expect(screen.queryByRole('heading', { name: 'Add Preamble' })).toBeNull());
	});
});
