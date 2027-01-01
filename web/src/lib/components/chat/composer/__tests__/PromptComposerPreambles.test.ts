import { settled } from 'svelte';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { PreamblesStore } from '$lib/preambles/preambles-store.svelte.js';
import { PREAMBLE_ERROR_CODES, type Preamble } from '$shared/preambles';
import { ApiError } from '$lib/api/client.js';
import * as snippets from '$lib/api/preamble-expansion.js';
import { ChatDraftStore } from '$lib/chat/composer/chat-draft-store.svelte.js';
import * as catalogApi from '$lib/api/preambles.js';
import * as selection from '$lib/api/chat-preambles.js';
import { globalPreamble } from '$lib/components/preambles/__tests__/preamble-fixtures.js';
import PromptComposerTestHost from './PromptComposerTestHost.svelte';
async function openInsertWindow(label = 'Add to message'): Promise<void> {
	await fireEvent.click(screen.getByRole('button', { name: label }));
	const menuItem = screen.queryByRole('menuitem', { name: new RegExp(label) });
	if (menuItem) await fireEvent.click(menuItem);
}
const script: Preamble = {
	...globalPreamble('00000000-0000-4000-8000-000000000001', 'Script: garcon-amp', ''),
	script: 'preamble(name="Example", description="Oracle guidance", groups={"default":{"guidance":"Test"}})',
	snippetShortName: 'amp',
};
const snapshot = { revision: 1, preambles: [script] };

function show(active = false, onChange?: () => void, catalog = snapshot, submit?: () => void) {
	vi.spyOn(selection, 'getChatPreambleSelection').mockImplementation(async (chatId, view) => ({
		success: true as const,
		chatId,
		transcriptViewId: view!,
		canonicalProjectPath: '/workspace/project',
		selection: { revision: 1, orderedPreambleIds: active ? [script.id] : [] },
		projection: {
			catalogRevision: 1,
			eligiblePreambles: active ? [{ id: script.id, title: script.title }] : [],
			unavailable: [],
		},
	}));
	render(PromptComposerTestHost, {
		selectedStatus: 'running',
		preambleSnapshot: catalog,
		onsubmit: submit,
		onSteerPreferredSubmit: submit,
		initialDrafts: { 'chat-1': '' },
		scriptPermission: onChange ? { value: 'off', onChange, resetKey: 'test' } : undefined,
	});
	return screen.getByRole('textbox') as HTMLTextAreaElement;
}

function mockRemoval(gate?: Promise<void>) {
	return vi
		.spyOn(selection, 'updateChatPreambleSelection')
		.mockImplementation(async (request) => {
			await gate;
			return {
				kind: 'committed' as const,
				response: {
					...request,
					success: true as const,
					commandType: 'chat-preambles-update' as const,
					status: 'updated' as const,
					mutationRevision: 2,
					noticeOrdinal: 1,
					selection: { revision: 2, orderedPreambleIds: [] },
					projection: { catalogRevision: 1, eligiblePreambles: [], unavailable: [] },
				},
			};
		});
}

describe('inserting script preambles', () => {
	afterEach(() => {
		cleanup();
		vi.restoreAllMocks();
		localStorage.clear();
	});
	it.each(['amp', 'AMP'])('attaches script by exact short name %s with title tooltip and trailing text', async name => {
		const input = show();
		await fireEvent.input(input, { target: { value: `/s ${name} notes` } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Remove Script: garcon-amp' });
		const chipText = screen.getByTitle('Script: garcon-amp');
		expect(chipText.textContent).toBe('Script: garcon-amp');
		expect(input.value).toBe('notes');
	});

	it.each(['garcon-amp', 'script:garcon-amp'])(
		'does not guess from title or prefixes for /s %s and opens the picker with typed search',
		async (token) => {
			vi.spyOn(snippets, 'expandPreamble').mockRejectedValue(
				new ApiError(404, 'Not found', PREAMBLE_ERROR_CODES.notFound),
			);
			const input = show();
			const text = `/s ${token}`;
			await fireEvent.input(input, { target: { value: text } });
			await fireEvent.keyDown(input, { key: 'Enter' });
			const search = (await screen.findByRole('combobox')) as HTMLInputElement;
			expect(search.value).toBe(token);
			expect(screen.queryByRole('button', { name: 'Remove Script: garcon-amp' })).toBeNull();
		},
	);

	it('cancels pending server insert on Close click and ignores its late answer', async () => {
		const pathP: Preamble = {
			...globalPreamble('00000000-0000-4000-8000-0000000000c7', 'Path prompt', 'Review {{arguments}} in {{project_path}}'),
			snippetShortName: 'pathp',
		};
		let resolveExpand!: (value: Awaited<ReturnType<typeof snippets.expandPreamble>>) => void;
		vi.spyOn(snippets, 'expandPreamble').mockImplementation(() => new Promise((resolve) => { resolveExpand = resolve; }));
		const input = show(false, undefined, { revision: 1, preambles: [pathP] });
		await fireEvent.input(input, { target: { value: 'Original text' } });
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /pathp/ }));
		const args = await screen.findByRole('textbox', { name: 'Arguments' });
		await fireEvent.input(args, { target: { value: 'mine' } });
		await fireEvent.keyDown(args, { key: 'Enter' });
		await waitFor(() => expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(true));

		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Close' }));
		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull());
		expect(input.value).toBe('Original text');

		resolveExpand({
			success: true, sourceId: pathP.id, sourceUpdatedAt: pathP.updatedAt,
			contextExecutorId: 'local', contextProjectPath: '/workspace/project', expandedText: 'LATE SHOULD NOT APPEAR',
		});
		await settled();
		expect(input.value).toBe('Original text');
	});

	it('attaches a script with no short name from the picker by its title', async () => {
		const { snippetShortName: _unnamedName, ...unnamedBase } = script;
		const unnamed = { ...unnamedBase, id: '00000000-0000-4000-8000-000000000099', title: 'Script: nameless' };
		const input = show(false, undefined, { revision: 1, preambles: [script, unnamed] });
		await fireEvent.click(screen.getByRole('button', { name: 'Add to message' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: /Add to message/ }));
		const search = (await screen.findByRole('combobox', { name: 'Search' })) as HTMLInputElement;
		await fireEvent.input(search, { target: { value: 'nameless' } });
		const option = await screen.findByRole('option', { name: /Script: nameless/ });
		expect(option.textContent).toContain('Script: nameless');
		await fireEvent.click(option);
		await waitFor(() => expect(screen.getAllByRole('button', { name: 'Remove Script: nameless' }).length).toBeGreaterThan(0));
		expect(input.value).toBe('');
	});
	it('attaches and removes a script locally without sending', async () => {
		const input = show();
		await fireEvent.input(input, { target: { value: '/s amp' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		const remove = await screen.findByRole('button', { name: 'Remove Script: garcon-amp' });
		expect(input.value).toBe('');
		expect(
			(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
		).toBe(true);
		await fireEvent.input(input, { target: { value: 'Review' } });
		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
			).toBe(false),
		);
		await fireEvent.click(remove);
		expect(screen.queryByText('Script: garcon-amp')).toBeNull();
		expect(input.value).toBe('Review');
		expect(selection.getChatPreambleSelection).not.toHaveBeenCalled();
	});
	it('keeps typing but blocks sends and further removals until a returned chip is removed', async () => {
		const { snippetShortName: _otherName, ...otherBase } = script;
		const other = { ...otherBase, id: '00000000-0000-4000-8000-000000000002', title: 'Task' };
		new ChatDraftStore().setPreambles('chat-1', [
			{ id: script.id, name: 'Script: garcon-amp', sent: true },
			{ id: other.id, name: other.title, sent: true },
		]);
		const submit = vi.fn();
		const input = show(true, undefined, { revision: 1, preambles: [script, other] }, submit);
		const gate = Promise.withResolvers<void>();
		const put = mockRemoval(gate.promise);
		await fireEvent.input(input, { target: { value: 'Review' } });
		const send = screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement;
		await waitFor(() => expect(send.disabled).toBe(false));
		const remove = screen.getByRole('button', { name: 'Remove Script: garcon-amp' });
		remove.focus();
		await fireEvent.click(remove);
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() => expect(put).toHaveBeenCalledOnce());
		expect(document.activeElement).toBe(input);
		expect(send.disabled).toBe(true);
		expect(remove.hasAttribute('disabled')).toBe(true);
		expect(screen.getByRole('button', { name: 'Remove Task' }).hasAttribute('disabled')).toBe(true);
		await fireEvent.input(input, { target: { value: 'Review this' } });
		await fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
		expect(submit).not.toHaveBeenCalled();
		gate.resolve();
		await waitFor(() => expect(send.disabled).toBe(false));
		expect(input.value).toBe('Review this');
		expect(screen.getByRole('button', { name: 'Remove Task' }).hasAttribute('disabled')).toBe(false);
	});

	it('checks the chat before removing a returned chip and keeps it on failure', async () => {
		new ChatDraftStore().setPreambles('chat-1', [{ id: script.id, name: 'Script: garcon-amp', sent: true }]);
		show(true);
		const put = mockRemoval().mockRejectedValueOnce(new Error('Save failed'));
		await fireEvent.click(screen.getByRole('button', { name: 'Remove Script: garcon-amp' }));
		await waitFor(() => expect(put).toHaveBeenCalledWith(expect.objectContaining({ orderedPreambleIds: [] })));
		await screen.findByText('Save failed');
		await fireEvent.click(screen.getByRole('button', { name: 'Remove Script: garcon-amp' }));
		await waitFor(() => expect(screen.queryByRole('button', { name: 'Remove Script: garcon-amp' })).toBeNull());
		expect(put).toHaveBeenCalledTimes(2);
	});

	it('ignores a second Enter while looking up a script', async () => {
		const input = show();
		const pending = Promise.withResolvers<void>();
		const load = vi.spyOn(PreamblesStore.prototype, 'loadInBackground').mockReturnValue(pending.promise);
		await fireEvent.input(input, { target: { value: '/s amp' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() => expect(load).toHaveBeenCalledOnce());
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(load).toHaveBeenCalledOnce();
		pending.resolve();
	});

	it('keeps server prompt expansion when no script has that alias', async () => {
		const expand = vi.spyOn(snippets, 'expandPreamble').mockRejectedValue(new Error('Unavailable'));
		const input = show();
		await openInsertWindow('Add to message');
		await screen.findByRole('option', { name: /review/ });
		await fireEvent.keyDown(screen.getByRole('combobox', { name: 'Search' }), { key: 'Escape' });
		await waitFor(() =>
			expect(screen.queryByRole('dialog', { name: 'Add to message' })).toBeNull(),
		);
		await fireEvent.input(input, { target: { value: '/s review' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() => expect(expand).toHaveBeenCalledOnce());
		expect(screen.queryByRole('button', { name: 'Remove Script: garcon-amp' })).toBeNull();
	});

	it('opens the picker with typed search when no exact short name fits', async () => {
		vi.spyOn(snippets, 'expandPreamble').mockRejectedValue(
			new ApiError(404, 'Not found', PREAMBLE_ERROR_CODES.notFound),
		);
		const input = show();
		await fireEvent.input(input, { target: { value: '/s unknownname' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		expect(((await screen.findByRole('combobox')) as HTMLInputElement).value).toBe('unknownname');
		expect(screen.queryByRole('button', { name: 'Remove Script: garcon-amp' })).toBeNull();
	});

	it('attaches an active script without expanding text for uppercase names', async () => {
		const load = vi.spyOn(snippets, 'expandPreamble');
		const input = show(true);
		await fireEvent.input(input, { target: { value: '/s AMP Review' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await waitFor(() => expect(input.value).toBe('Review'));
		expect(screen.queryByRole('button', { name: 'Remove Script: garcon-amp' })).toBeTruthy();
		expect(load).not.toHaveBeenCalled();
	});

	it('accepts another invocation from Send while a chip is blocked', async () => {
		const change = vi.fn();
		const input = show(false, change);
		await fireEvent.input(input, { target: { value: '/s amp' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Turn on' });
		await fireEvent.input(input, { target: { value: '/s amp Review' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Send message' }));
		await waitFor(() => expect(input.value).toBe('Review'));
		expect(screen.getAllByRole('button', { name: 'Remove Script: garcon-amp' })).toHaveLength(1);
		await screen.findByText('Scripts are off in this chat.');
		expect(input.value).toBe('Review');
		expect(
			(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
		).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Turn on' }));
		expect(change).toHaveBeenCalledWith('executor');
	});

	it('allows a picture with a script and no words', async () => {
		const input = show();
		await fireEvent.input(input, { target: { value: '/s amp' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		await screen.findByRole('button', { name: 'Remove Script: garcon-amp' });
		const image = new File(['image'], 'capture.png', { type: 'image/png' });
		await fireEvent.change(document.querySelector('input[type="file"]')!, { target: { files: [image] } });
		expect((screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled).toBe(false);
	});

	it('opens the picker for partial names and removes the typed invocation on selection', async () => {
		vi.spyOn(snippets, 'expandPreamble').mockRejectedValue(
			new ApiError(404, 'Not found', PREAMBLE_ERROR_CODES.notFound),
		);
		const input = show();
		await fireEvent.input(input, { target: { value: '/s am' } });
		await fireEvent.keyDown(input, { key: 'Enter' });
		const search = (await screen.findByRole('combobox', {
			name: 'Search',
		})) as HTMLInputElement;
		expect(search.value).toBe('am');
		await fireEvent.click(await screen.findByRole('option', { name: /amp/ }));
		expect(input.value).toBe('');
		expect(await screen.findByRole('button', { name: 'Remove Script: garcon-amp' })).toBeTruthy();
	});

	it('blocks and allows removing a restored chip marked Deleted or unavailable', async () => {
		const drafts = new ChatDraftStore();
		drafts.setPreambles('chat-1', [{ id: script.id, name: 'Script: garcon-amp' }]);
		render(PromptComposerTestHost, {
			selectedStatus: 'running',
			initialDrafts: { 'chat-1': 'Review' },
			preambleSnapshot: { revision: 2, preambles: [] },
		});
		expect(await screen.findByText('Deleted or unavailable')).toBeTruthy();
		const send = screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement;
		expect(send.disabled).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Remove Script: garcon-amp' }));
		expect(send.disabled).toBe(false);
	});

	it('does not block a restored chip outside the project path when picked by hand', async () => {
		const outside = {
			...script,
			scope: {
				type: 'project-paths' as const,
				rules: [{ projectPath: '/outside', includeNested: true }],
			},
		};
		new ChatDraftStore().setPreambles('chat-1', [{ id: script.id, name: 'Script: garcon-amp' }]);
		render(PromptComposerTestHost, {
			selectedStatus: 'running',
			initialDrafts: { 'chat-1': 'Review' },
			preambleSnapshot: {
				revision: 2,
				preambles: [outside],
			},
		});
		await screen.findByRole('button', { name: 'Remove Script: garcon-amp' });
		expect(screen.queryByText('Outside this project')).toBeNull();
		await waitFor(() =>
			expect(
				(screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement).disabled,
			).toBe(false),
		);
	});
	it('allows the server to decide when the catalog fails to load', async () => {
		new ChatDraftStore().setPreambles('chat-1', [{ id: script.id, name: 'Saved' }]);
		const load = vi.spyOn(catalogApi, 'getPreambles').mockRejectedValue(new Error('Unavailable'));
		render(PromptComposerTestHost, {
			selectedStatus: 'running',
			initialDrafts: { 'chat-1': 'Review' },
			preambleSnapshot: null,
		});
		await waitFor(() => expect(load).toHaveBeenCalledOnce());
		const send = screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement;
		await waitFor(() => expect(send.disabled).toBe(false));
		const chip = screen.getByRole('button', { name: 'Remove Saved' }).parentElement!;
		expect(chip.querySelector(':scope > svg')).toBeTruthy();
	});

	it('keeps catalog rows attachable through a pending and failed selection request', async () => {
		new ChatDraftStore().setPreambles('chat-1', [
			{ id: script.id, name: 'Script: garcon-amp', sent: true },
		]);
		const input = show();
		const pending = Promise.withResolvers<never>();
		vi.mocked(selection.getChatPreambleSelection).mockReturnValueOnce(pending.promise);
		await openInsertWindow('Add to message');
		await screen.findByRole('option', { name: /review/ });
		const search = screen.getByRole('combobox', { name: 'Search' });
		await fireEvent.input(search, { target: { value: 'amp' } });
		expect(screen.queryByText('Nothing found')).toBeNull();
		expect(screen.getByRole('option', { name: /amp/ })).toBeTruthy();
		expect(screen.getByRole('button', { name: 'This chat · …' })).toBeTruthy();
		pending.reject(new Error('Selection unavailable'));
		await screen.findByText('Selection unavailable');
		expect(screen.getByRole('button', { name: 'This chat · …' })).toBeTruthy();
		await fireEvent.click(await screen.findByRole('option', { name: /amp/ }));
		expect(input).toBeTruthy();
		expect(
			(await screen.findAllByRole('button', { name: 'Remove Script: garcon-amp' })).length,
		).toBeGreaterThan(0);
	});

	it('leaves scripts out of the literal chat picker', async () => {
		render(PromptComposerTestHost, {
			selectedStatus: 'running',
			executionPolicy: 'literal',
			preambleSnapshot: snapshot,
		});
		await openInsertWindow('Add a prompt');
		expect(await screen.findByRole('dialog', { name: 'Add a prompt' })).toBeTruthy();
		const row = await screen.findByRole('option', { name: /review/ });
		expect(row.querySelector('svg')).toBeTruthy();
		expect(screen.queryByRole('option', { name: /amp/ })).toBeNull();
	});

	it('reopens Arguments with typed text when server expansion fails', async () => {
		const pathPrompt: Preamble = {
			...globalPreamble(
				'00000000-0000-4000-8000-000000000009',
				'Path review',
				'Review {{arguments}} in {{project_path}}',
			),
			snippetShortName: 'pathrev',
		};
		vi.spyOn(snippets, 'expandPreamble').mockRejectedValueOnce(new Error('Path offline'));
		show(false, undefined, { revision: 1, preambles: [pathPrompt] });
		await openInsertWindow('Add to message');
		await fireEvent.click(await screen.findByRole('option', { name: /pathrev/ }));
		const field = (await screen.findByRole('textbox', {
			name: 'Arguments',
		})) as HTMLTextAreaElement;
		await fireEvent.input(field, { target: { value: 'keep these words' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		await waitFor(() =>
			expect(
				(screen.getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value,
			).toBe('keep these words'),
		);
	});
});
