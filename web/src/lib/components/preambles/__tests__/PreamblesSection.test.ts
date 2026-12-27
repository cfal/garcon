import { EditorView } from '@codemirror/view';
import { tick } from 'svelte';
import * as client from '$lib/api/client.js';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/client';
import type { PreamblesStore } from '$lib/preambles/preambles-store.svelte';
import { PREAMBLE_ERROR_CODES, type Preamble, type PreamblesSnapshot } from '$shared/preambles';
import { DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID } from '$shared/agents';
import PreamblesSectionTestHost from './PreamblesSectionTestHost.svelte';

function globalPreamble(id: string, title: string, content: string): Preamble {
	return {
		id,
		enabled: true,
		title,
		content,
		scope: { type: 'global' },
		agentIds: [],
		tagFilter: { mode: 'any', tags: [] },
		createdAt: '2029-01-01T00:00:00.000Z',
		updatedAt: '2029-01-01T00:00:00.000Z',
	};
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

describe('PreamblesSection', () => {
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
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 0, preambles: [] },
			deps: { create },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Add preamble' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Toggle Codex' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'All of these tags' }));
		const tagInput = screen.getByRole('combobox', { name: 'Add a preamble tag filter' });
		await fireEvent.input(tagInput, { target: { value: 'Review Needed' } });
		await fireEvent.keyDown(tagInput, { key: 'Enter' });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Filtered conventions' },
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'Preamble text' }), {
			target: { value: 'Use filtered conventions.' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Save Preamble' }));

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

	it('shows shipped source with a Built in mark only on built-in rows', async () => {
		const source = 'preamble(name="Shipped", groups={"default":{"guidance":"Hello"}})';
		const builtIn = {
			...globalPreamble('built', 'Script: example', ''),
			kind: 'built-in' as const,
			script: source,
		};
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 1,
				preambles: [builtIn, globalPreamble('custom', 'Custom', 'Custom text')],
			},
		});

		expect(document.querySelectorAll('[data-slot="preamble-built-in"]')).toHaveLength(1);
		expect(screen.getByText('Built in')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Script: example' }));
		await waitFor(() => {
			expect(document.querySelector('.cm-content')?.textContent).toBe(source);
		});
	});

	it('restores selected built-ins with deleted ticked and edited unticked by default', async () => {
		const deleted = { id: 'deleted-id', title: 'Script: deleted', deleted: true };
		const edited = { id: 'edited-id', title: 'Script: edited', deleted: false };
		const restored = [
			{ ...globalPreamble(deleted.id, deleted.title, ''), kind: 'built-in' as const },
			{ ...globalPreamble(edited.id, edited.title, ''), kind: 'built-in' as const },
		];
		const restore = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 2, preambles: restored, restorablePreambles: [] },
		});
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 1,
				preambles: [globalPreamble(edited.id, 'Custom edit', 'Custom text')],
				restorablePreambles: [deleted, edited],
			},
			deps: { restore },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Restore built-in preambles' }));
		const dialog = screen.getByRole('dialog', { name: 'Restore built-in preambles' });
		const boxes = within(dialog).getAllByRole('checkbox') as HTMLInputElement[];
		expect(boxes.map((box) => box.checked)).toEqual([true, false]);
		await fireEvent.click(boxes[1]);
		await fireEvent.click(within(dialog).getByRole('button', { name: 'Restore selected' }));

		expect(restore).toHaveBeenCalledWith({
			expectedRevision: 1,
			ids: [deleted.id, edited.id],
		});
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Restore built-in preambles' })).toBeNull());
		expect(document.querySelectorAll('[data-slot="preamble-built-in"]')).toHaveLength(2);
		expect((screen.getByRole('button', { name: 'Restore built-in preambles' }) as HTMLButtonElement).disabled).toBe(true);
		expect(screen.getByText('No deleted or edited built-in preambles to restore.')).toBeTruthy();
	});

	it('renders singular and plural project path counts', () => {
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
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [single, multiple] },
		});

		expect(screen.getByText('1 project path')).toBeTruthy();
		expect(screen.getByText('2 project paths')).toBeTruthy();
	});

	it('shows a missing text file beside the healthy rows', async () => {
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 2,
				preambles: [globalPreamble('broken', 'Broken', ''), globalPreamble('ok', 'Healthy', 'Hello')],
				textErrors: { broken: 'Missing content.txt' },
			},
		});
		expect(screen.getByText('Missing content.txt')).toBeTruthy();
		expect(screen.getByText('Healthy')).toBeTruthy();
		const automatic = screen.getAllByRole('switch') as HTMLButtonElement[];
		expect(automatic.map((toggle) => toggle.disabled)).toEqual([true, false]);
		expect(automatic[0]?.getAttribute('aria-checked')).toBe('false');
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Broken' }));
		await screen.findByRole('heading', { name: 'Edit Preamble' });
		expect(document.getElementById('preamble-enabled')?.getAttribute('aria-checked')).toBe('true');
	});

	it('opens the retained text when the combined limit is exceeded', async () => {
		render(PreamblesSectionTestHost, {
			snapshot: {
				revision: 2,
				preambles: [globalPreamble('large', 'Large', 'Keep this text')],
				textErrors: { large: 'Combined limit exceeded' },
			},
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Large' }));
		expect(await screen.findByDisplayValue('Keep this text')).toBeTruthy();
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

		const errors = document.querySelectorAll('[data-slot="preamble-row-script-error"]');
		expect(errors).toHaveLength(1);
		expect(errors[0].textContent).toContain('line 3: Unsupported call removed_call');
		expect(errors[0].closest('[data-slot="preamble-row"]')?.textContent).toContain('Old team');
		expect(errors[0].textContent).toContain('stays off until you edit it');
		const automatic = screen.getAllByRole('switch') as HTMLButtonElement[];
		expect(automatic.map((toggle) => toggle.disabled)).toEqual([true, false]);
	});

	it('shows automatic agent and tag filters on catalog rows', () => {
		const filtered: Preamble = {
			...globalPreamble('filtered', 'Filtered conventions', 'Filtered body.'),
			agentIds: ['codex'],
			tagFilter: { mode: 'all', tags: ['review-needed', 'backend'] },
		};
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [filtered] },
		});

		const row = document.querySelector<HTMLElement>('[data-slot="preamble-row"]')!;
		expect(row.querySelectorAll('[data-slot="preamble-row-agent-filter"]')).toHaveLength(1);
		expect(within(row).getByText('Codex')).toBeTruthy();
		expect(within(row).getByText('review-needed')).toBeTruthy();
		expect(within(row).getByText('backend')).toBeTruthy();
		expect(row.querySelector('[data-slot="preamble-row-filters"]')?.getAttribute('title')).toBe(
			'All of these tags',
		);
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
			],
		};
		render(PreamblesSectionTestHost, { snapshot });
		const filter = screen.getByRole('searchbox', { name: 'Filter preambles' });

		await fireEvent.input(filter, { target: { value: 'project checks' } });
		expect(screen.queryByText('Global conventions')).toBeNull();
		expect(screen.getByText('Project conventions')).toBeTruthy();
		expect(
			(screen.getByRole('button', { name: 'Move Project conventions up' }) as HTMLButtonElement)
				.disabled,
		).toBe(true);

		await fireEvent.input(filter, { target: { value: '/WORKSPACE/PROJECT' } });
		expect(screen.getByText('Project conventions')).toBeTruthy();
		await fireEvent.input(filter, { target: { value: 'missing' } });
		expect(screen.getByText('No matching preambles')).toBeTruthy();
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
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [enabled] },
			deps: { update },
		});

		await fireEvent.click(screen.getByRole('switch', { name: 'Exclude Global conventions from defaults' }));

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
		expect(await screen.findByText('Manual only')).toBeTruthy();
		expect(screen.getByRole('switch', { name: 'Include Global conventions by default' })).toBeTruthy();
	});

	it('keeps a short-name conflict editable', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const conflict = new ApiError(409, 'name conflict', 'PREAMBLE_SNIPPET_NAME_CONFLICT');
		const update = vi.fn().mockRejectedValue(conflict);
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { update },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		const shortName = await screen.findByRole('textbox', {
			name: 'Snippet short name (optional)',
		});
		await fireEvent.input(shortName, { target: { value: 'existing' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Save Preamble' }));

		expect(await screen.findByText(/name conflict/i)).toBeTruthy();
		expect(screen.queryByText(/changed while the editor was open/i)).toBeNull();
		expect((screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement).disabled).toBe(
			false,
		);
	});

	it('marks an open edit stale when the catalog revision changes', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		let store!: PreamblesStore;
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			onStore: (value: PreamblesStore) => {
				store = value;
			},
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await screen.findByRole('heading', { name: 'Edit Preamble' });
		store.applySnapshot({
			revision: 2,
			preambles: [{ ...original, title: 'Externally changed conventions' }],
		});

		await waitFor(() => {
			expect(screen.getByText(/changed while the editor was open/i)).toBeTruthy();
			expect(
				(screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement).disabled,
			).toBe(true);
		});
	});

	it('shows the chat ID placeholder legend under the preamble composer', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));

		const help = await screen.findByText('Use {{chat_id}} for the chat receiving this preamble.');
		const composer = screen.getByRole('textbox', { name: 'Preamble text' });
		expect(composer.getAttribute('aria-describedby')).toContain(help.id);
	});

	it('keeps an edit stale after a revision-conflict refresh', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const conflict = new ApiError(409, 'revision conflict', 'PREAMBLE_REVISION_CONFLICT');
		const update = vi.fn().mockRejectedValue(conflict);
		const get = vi.fn().mockResolvedValue({
			revision: 2,
			preambles: [{ ...original, title: 'Externally changed conventions' }],
		});
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get, update },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Save Preamble' }));

		await waitFor(() =>
			expect(update).toHaveBeenCalledWith(
				expect.objectContaining({
					expectedRevision: 1,
				}),
			),
		);
		expect(get).toHaveBeenCalledOnce();
		expect(await screen.findByText(/changed while the editor was open/i)).toBeTruthy();
		const saveButton = await screen.findByRole('button', { name: 'Save Preamble' });
		expect((saveButton as HTMLButtonElement).disabled).toBe(true);
		await fireEvent.click(saveButton);
		expect(update).toHaveBeenCalledOnce();
	});

	it('stale-locks an edit when the revision-conflict refresh fails', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const conflict = new ApiError(409, 'revision conflict', 'PREAMBLE_REVISION_CONFLICT');
		const update = vi.fn().mockRejectedValue(conflict);
		const get = vi.fn().mockRejectedValue(new Error('refresh unavailable'));
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get, update },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Save Preamble' }));

		expect(await screen.findByText(/changed while the editor was open/i)).toBeTruthy();
		expect(
			(screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement).disabled,
		).toBe(true);
		await fireEvent.keyDown(screen.getByRole('textbox', { name: 'Preamble text' }), {
			key: 'Enter',
			ctrlKey: true,
		});
		expect(update).toHaveBeenCalledOnce();
	});

	it('disables catalog entry points while a row mutation is pending', async () => {
		let resolveReorder!: (value: { success: true; snapshot: PreamblesSnapshot }) => void;
		const reorder = vi.fn(
			() =>
				new Promise<{
					success: true;
					snapshot: PreamblesSnapshot;
				}>((resolve) => {
					resolveReorder = resolve;
				}),
		);
		const first = globalPreamble('first', 'First conventions', 'First body.');
		const second = globalPreamble('second', 'Second conventions', 'Second body.');
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [first, second] },
			deps: { reorder },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Move Second conventions up' }));
		await waitFor(() => expect(reorder).toHaveBeenCalledOnce());
		expect(
			(screen.getByRole('button', { name: 'Add preamble' }) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(
			(screen.getByRole('button', { name: 'Refresh preambles' }) as HTMLButtonElement).disabled,
		).toBe(true);

		resolveReorder({
			success: true,
			snapshot: { revision: 2, preambles: [second, first] },
		});
		await waitFor(() => {
			expect(
				(screen.getByRole('button', { name: 'Add preamble' }) as HTMLButtonElement).disabled,
			).toBe(false);
		});
	});

	it('associates scope errors with each invalid project path input', async () => {
		const scoped = projectPreamble('path', 'Project conventions', 'Project body.');
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [scoped] },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Project conventions' }));
		const pathInput = await screen.findByRole('textbox', { name: 'Project path' });
		await fireEvent.input(pathInput, { target: { value: '' } });
		const error = screen.getByText('Add at least one project path.');

		expect(pathInput.getAttribute('aria-invalid')).toBe('true');
		expect(pathInput.getAttribute('aria-describedby')).toContain(error.id);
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
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [scoped] },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Project conventions' }));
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
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get, remove },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Remove Global conventions' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Remove preamble' }));

		expect(remove).toHaveBeenNthCalledWith(1, { expectedRevision: 1, id: 'global' });
		expect(await screen.findByText(/Preambles changed/)).toBeTruthy();
		expect(screen.getByRole('dialog', { name: 'Remove Preamble' }).isConnected).toBe(true);
		expect(screen.getByText('Remove "Renamed externally"? This cannot be undone.')).toBeTruthy();

		await fireEvent.click(screen.getByRole('button', { name: 'Remove preamble' }));
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Remove Preamble' })).toBeNull());
		expect(remove).toHaveBeenNthCalledWith(2, { expectedRevision: 2, id: 'global' });
	});

	it('closes the delete confirmation and reports when the preamble was already removed', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const conflict = new ApiError(409, 'Preambles changed', 'PREAMBLE_REVISION_CONFLICT');
		const remove = vi.fn().mockRejectedValueOnce(conflict);
		const get = vi.fn().mockResolvedValue({ revision: 2, preambles: [] });
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get, remove },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Remove Global conventions' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Remove preamble' }));

		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Remove Preamble' })).toBeNull());
		expect(await screen.findByText('"Global conventions" was already removed.')).toBeTruthy();
		expect(remove).toHaveBeenCalledOnce();
	});

	it('blocks edit saves and delete confirmations while preambles are refreshing', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		let resolveRefresh!: (value: PreamblesSnapshot) => void;
		const get = vi.fn(
			() =>
				new Promise<PreamblesSnapshot>((resolve) => {
					resolveRefresh = resolve;
				}),
		);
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
		const contentInput = await screen.findByRole('textbox', { name: 'Preamble text' });
		const pendingEditRefresh = store.refresh();
		const saveButton = screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement;
		await waitFor(() => expect(saveButton.disabled).toBe(true));

		await fireEvent.keyDown(contentInput, { key: 'Enter', ctrlKey: true });
		expect(update).not.toHaveBeenCalled();

		resolveRefresh({ revision: 1, preambles: [original] });
		await pendingEditRefresh;
		await waitFor(() => expect(saveButton.disabled).toBe(false));
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Edit Preamble' })).toBeNull());

		await fireEvent.click(screen.getByRole('button', { name: 'Remove Global conventions' }));
		const pendingRemoveRefresh = store.refresh();
		const removeButton = (await screen.findByRole('button', {
			name: 'Remove preamble',
		})) as HTMLButtonElement;
		await waitFor(() => expect(removeButton.disabled).toBe(true));

		resolveRefresh({ revision: 1, preambles: [original] });
		await pendingRemoveRefresh;
		await waitFor(() => expect(removeButton.disabled).toBe(false));
		await fireEvent.click(removeButton);
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Remove Preamble' })).toBeNull());
		expect(remove).toHaveBeenCalledWith({ expectedRevision: 1, id: 'global' });
	});

	it('treats same-revision PREAMBLE_NOT_FOUND on remove as already removed and refreshes the catalog', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const notFound = new ApiError(404, 'Preamble not found', PREAMBLE_ERROR_CODES.notFound);
		const remove = vi.fn().mockRejectedValueOnce(notFound);
		const get = vi.fn().mockResolvedValueOnce({ revision: 1, preambles: [] });
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get, remove },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Remove Global conventions' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Remove preamble' }));

		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Remove Preamble' })).toBeNull());
		expect(await screen.findByText('"Global conventions" was already removed.')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Remove Global conventions' })).toBeNull();
		expect(remove).toHaveBeenCalledOnce();
		expect(get).toHaveBeenCalledOnce();
	});

	it('treats same-revision PREAMBLE_NOT_FOUND on edit as already removed and refreshes the catalog', async () => {
		const original = globalPreamble('global', 'Global conventions', 'Use the shared defaults.');
		const notFound = new ApiError(404, 'Preamble not found', PREAMBLE_ERROR_CODES.notFound);
		const update = vi.fn().mockRejectedValueOnce(notFound);
		const get = vi.fn().mockResolvedValueOnce({ revision: 1, preambles: [] });
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [original] },
			deps: { get, update },
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Edit Global conventions' }));
		await fireEvent.click(await screen.findByRole('button', { name: 'Save Preamble' }));

		expect(await screen.findByText(/"Global conventions" was already removed\./)).toBeTruthy();
		expect(
			((await screen.findByRole('button', { name: 'Save Preamble' })) as HTMLButtonElement).disabled,
		).toBe(true);
		expect(screen.queryByRole('button', { name: 'Edit Global conventions' })).toBeNull();
		expect(update).toHaveBeenCalledOnce();
		expect(get).toHaveBeenCalledOnce();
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

	afterEach(() => { vi.restoreAllMocks(); });

	async function pythonEditor(expected?: string): Promise<EditorView> {
		return waitFor(() => {
			const element = document.querySelector<HTMLElement>('.cm-content');
			const editor = element && EditorView.findFromDOM(element);
			if (!editor || (expected !== undefined && editor.state.doc.toString() !== expected)) {
				throw new Error('Waiting for Python editor');
			}
			return editor;
		}, { timeout: 5000 });
	}

	async function importSource(): Promise<EditorView> {
		await fireEvent.change(screen.getByLabelText('Import .py'), {
			target: { files: [new File([source], 'shared.py', { type: 'text/x-python' })] },
		});
		return pythonEditor(source);
	}

	it('previews groups on demand, hides an outdated preview after an edit, and exports only Python', async () => {
		const post = vi.spyOn(client, 'apiPost')
			.mockRejectedValueOnce(new Error('Invalid declaration'))
			.mockResolvedValueOnce(preview);
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 0, preambles: [] },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add preamble' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'Python script' }));
		const editor = await importSource();
		expect(screen.queryByLabelText('Preamble text')).toBeNull();
		expect(screen.queryByLabelText('Snippet short name (optional)')).toBeNull();
		const save = screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement;
		const inspect = screen.getByRole('button', { name: 'Preview groups' });
		await waitFor(() => expect(save.disabled).toBe(false));
		expect(screen.queryByText('Preview the groups before saving.')).toBeNull();
		expect(post).not.toHaveBeenCalled();

		await fireEvent.click(inspect);
		expect(await screen.findByText('Invalid declaration')).toBeTruthy();
		expect(save.disabled).toBe(false);

		await fireEvent.click(inspect);
		expect(post).toHaveBeenLastCalledWith('/api/v1/preambles/preview', { script: source }, {
			signal: expect.any(AbortSignal),
		});
		expect(await screen.findByText('member', { selector: 'strong' })).toBeTruthy();
		expect(screen.getByText('Lead', { selector: 'pre' })).toBeTruthy();
		expect(screen.getByText('Assist', { selector: 'pre' })).toBeTruthy();
		expect(screen.getByText('report(body)', { selector: 'pre' })).toBeTruthy();

		const edited = `${source}# edited\n`;
		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: edited } });
		await waitFor(() => {
			expect(screen.queryByText('Lead', { selector: 'pre' })).toBeNull();
			expect(screen.queryByText('member', { selector: 'strong' })).toBeNull();
		});
		expect(save.disabled).toBe(false);

		const url = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:shared');
		let filename = '';
		vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
			filename = this.download;
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Export .py' }));
		expect(filename).toBe('shared.py');
		const file = url.mock.calls[0]![0] as Blob;
		expect(file.type).toBe('text/x-python');
		expect(await file.text()).toBe(edited);
	});

	it('pastes a new Python script, titles it, and saves without a preview', async () => {
		const post = vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		const create = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 1, preambles: [
				{ ...globalPreamble('created', 'Pasted roles', ''), enabled: false, script: source },
			] },
		});
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 0, preambles: [] },
			deps: { create },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add preamble' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'Python script' }));
		const editor = await pythonEditor('');
		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: source } });
		expect(editor.state.doc.toString()).toBe(source);
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Pasted roles' },
		});
		const save = screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement;
		await waitFor(() => expect(save.disabled).toBe(false));
		expect(post).not.toHaveBeenCalled();
		await fireEvent.click(save);

		await waitFor(() => expect(create).toHaveBeenCalledTimes(1));
		expect(create).toHaveBeenCalledWith({
			expectedRevision: 0,
			preamble: {
				title: 'Pasted roles', content: '', enabled: false, script: source, scope: { type: 'global' },
				agentIds: [], tagFilter: { mode: 'any', tags: [] },
			},
		});
		expect(post).toHaveBeenCalledWith('/api/v1/preambles/preview', { script: source }, { signal: undefined });
		await waitFor(() => expect(screen.queryByRole('heading', { name: 'Add Preamble' })).toBeNull());
	});

	it.each(['switch off', 'shorten'])('can %s a script over the combined limit', async (action) => {
		const original = source.replace('Lead', 'Longer guidance');
		const installed = { ...globalPreamble('example', 'Example', ''), script: original };
		const reason = 'The combined preamble text is too long.';
		const enabled = action === 'shorten';
		const script = enabled ? source : original;
		const update = vi.fn().mockResolvedValue({
			success: true, snapshot: { revision: 2, preambles: [{ ...installed, enabled, script }] },
		});
		vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [installed], scriptErrors: { example: reason } },
			deps: { update },
		});
		expect(screen.getByText(reason)).toBeTruthy();
		expect(screen.queryByText(/stays off until you edit it/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Example' }));
		const editor = await pythonEditor(original);
		if (enabled) {
			editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: script } });
			await tick();
		} else {
			await fireEvent.click(document.getElementById('preamble-enabled')!);
		}
		await fireEvent.click(screen.getByRole('button', { name: 'Save Preamble' }));
		await waitFor(() => expect(update).toHaveBeenCalledOnce());
		expect(update.mock.calls[0]?.[0]).toMatchObject({ preamble: { enabled, script } });
		await waitFor(() => expect(screen.queryByText(reason)).toBeNull());
	});

	it('replaces installed script text in a plain editor and saves without a preview', async () => {
		const original = [
			'def old_report(body): return body',
			'preamble(name="Example", groups={',
			'    "default": {"guidance": "Old guidance"},',
			'})',
			'',
		].join('\n');
		const installed = { ...projectPreamble('example', 'Example', ''), script: original };
		const update = vi.fn().mockResolvedValue({
			success: true, snapshot: { revision: 2, preambles: [{ ...installed, script: source }] },
		});
		const post = vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 1, preambles: [installed] }, deps: { update },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Edit Example' }));
		const editor = await pythonEditor(original);
		const save = screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement;
		expect(save.disabled).toBe(false);
		expect(screen.queryByText('Preview the groups before saving.')).toBeNull();

		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: source } });
		await tick();
		expect(editor.state.doc.toString()).toBe(source);
		expect(editor.contentDOM.querySelector('.cm-deletedChunk')).toBeNull();
		expect(editor.contentDOM.textContent).toBe(source.replaceAll('\n', ''));
		expect(save.disabled).toBe(false);
		expect(update).not.toHaveBeenCalled();
		expect(post).not.toHaveBeenCalled();
		await fireEvent.click(save);

		await waitFor(() => expect(update).toHaveBeenCalledTimes(1));
		expect(update).toHaveBeenCalledWith({
			expectedRevision: 1, id: installed.id,
			preamble: {
				title: installed.title, content: '', enabled: true, script: source, scope: installed.scope,
				agentIds: [], tagFilter: { mode: 'any', tags: [] },
			},
		});
		expect(post).toHaveBeenCalledWith('/api/v1/preambles/preview', { script: source }, { signal: undefined });
		await waitFor(() => expect(screen.queryByRole('heading', { name: 'Edit Preamble' })).toBeNull());
	});

	it('shows the parser reason for a mistaken script without saving and saves a correction', async () => {
		const invalidSource = 'value = 1\n';
		const post = vi.spyOn(client, 'apiPost')
			.mockRejectedValueOnce(new ApiError(400, 'Missing preamble() declaration', 'PREAMBLE_VALIDATION_FAILED'))
			.mockResolvedValueOnce(preview);
		const create = vi.fn().mockResolvedValue({
			success: true,
			snapshot: { revision: 1, preambles: [
				{ ...globalPreamble('created', 'Mistaken script', ''), enabled: false, script: source },
			] },
		});
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 0, preambles: [] },
			deps: { create },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add preamble' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'Python script' }));
		const editor = await pythonEditor('');
		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: invalidSource } });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Mistaken script' },
		});
		const save = screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement;
		await tick();
		expect(save.disabled).toBe(false);
		await fireEvent.click(save);

		expect(await screen.findByText('The preamble could not be saved: Missing preamble() declaration')).toBeTruthy();
		expect(create).not.toHaveBeenCalled();
		expect(post).toHaveBeenCalledTimes(1);
		expect(editor.state.doc.toString()).toBe(invalidSource);
		expect(editor.contentDOM.textContent).toContain('value = 1');
		await waitFor(() => expect(save.disabled).toBe(false));

		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: source } });
		await tick();
		expect(save.disabled).toBe(false);
		await fireEvent.click(save);

		await waitFor(() => expect(create).toHaveBeenCalledTimes(1));
		expect(create).toHaveBeenCalledWith({
			expectedRevision: 0,
			preamble: {
				title: 'Mistaken script', content: '', enabled: false, script: source, scope: { type: 'global' },
				agentIds: [], tagFilter: { mode: 'any', tags: [] },
			},
		});
		expect(post).toHaveBeenLastCalledWith('/api/v1/preambles/preview', { script: source }, { signal: undefined });
		await waitFor(() => expect(screen.queryByRole('heading', { name: 'Add Preamble' })).toBeNull());
	});

	it('shows the server reason for an invalid script, keeps the text, and saves a correction', async () => {
		const invalidSource = 'import os\n';
		const post = vi.spyOn(client, 'apiPost').mockResolvedValue(preview);
		const create = vi.fn()
			.mockRejectedValueOnce(new ApiError(400, 'Preamble is invalid', 'PREAMBLE_VALIDATION_FAILED'))
			.mockResolvedValueOnce({
				success: true,
				snapshot: { revision: 1, preambles: [
					{ ...globalPreamble('created', 'Invalid script', ''), enabled: false, script: source },
				] },
			});
		render(PreamblesSectionTestHost, {
			snapshot: { revision: 0, preambles: [] },
			deps: { create },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add preamble' }));
		await fireEvent.click(screen.getByRole('radio', { name: 'Python script' }));
		const editor = await pythonEditor('');
		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: invalidSource } });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Title' }), {
			target: { value: 'Invalid script' },
		});
		const save = screen.getByRole('button', { name: 'Save Preamble' }) as HTMLButtonElement;
		expect(save.disabled).toBe(false);
		await fireEvent.click(save);

		expect(await screen.findByText('The preamble could not be saved: Preamble is invalid')).toBeTruthy();
		expect(editor.state.doc.toString()).toBe(invalidSource);
		expect(editor.contentDOM.textContent).toContain('import os');
		await waitFor(() => expect(save.disabled).toBe(false));

		editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: source } });
		expect(editor.state.doc.toString()).toBe(source);
		await tick();
		expect(save.disabled).toBe(false);
		await fireEvent.click(save);

		await waitFor(() => expect(create).toHaveBeenCalledTimes(2));
		expect(create.mock.calls[0]?.[0]).toMatchObject({ preamble: { script: invalidSource } });
		expect(create).toHaveBeenNthCalledWith(2, {
			expectedRevision: 0,
			preamble: {
				title: 'Invalid script', content: '', enabled: false, script: source, scope: { type: 'global' },
				agentIds: [], tagFilter: { mode: 'any', tags: [] },
			},
		});
		expect(post).toHaveBeenCalledTimes(2);
		await waitFor(() => expect(screen.queryByRole('heading', { name: 'Add Preamble' })).toBeNull());
	});
});
