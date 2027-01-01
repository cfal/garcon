import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, describe, expect, it } from 'vitest';
import type { Preamble } from '$shared/preambles';
import ComposerSnippetPaletteTestHost from './ComposerSnippetPaletteTestHost.svelte';

const extraScript: Preamble = {
	id: '00000000-0000-4000-8000-0000000000f1',
	enabled: false,
	title: 'Script: garcon-amp',
	snippetShortName: 'amp',
	content: '',
	script: 'preamble(name="Amp")\ndescription="Delegate research"\n',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const aliaslessPrompt: Preamble = {
	id: '00000000-0000-4000-8000-0000000000f2',
	enabled: false,
	title: 'House rules without alias',
	content: 'Always write tests\nsecond line',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

describe('Add to message palette window', () => {
	afterEach(cleanup);

	it('loads the prompt catalog once when opened and offers entries without an alias', async () => {
		render(ComposerSnippetPaletteTestHost, { count: 2, extraPreambles: [aliaslessPrompt] });

		const option = await screen.findByRole('option', { name: /House rules without alias/ });
		expect(option.textContent).toContain('Always write tests');
		expect(option.textContent).not.toContain('preamble');
		expect(option.textContent).not.toContain('script');
		expect(screen.getByTestId('load-count').textContent).toBe('1');
	});

	it('uses "Add a prompt" dialog and only prompt rows for onlyPrompts windows', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			extraPreambles: [extraScript],
			onlyPrompts: true,
			showThisChat: true,
		});

		expect(await screen.findByRole('dialog', { name: 'Add a prompt' })).toBeTruthy();
		expect(screen.queryByRole('option', { name: /garcon-amp/ })).toBeNull();
		expect(screen.queryByRole('button', { name: /This chat/ })).toBeNull();
	});

	it('prefills the search from the captured trigger query', async () => {
		render(ComposerSnippetPaletteTestHost, { initialQuery: 'summarize' });

		const search = (await screen.findByRole('combobox', {
			name: 'Search',
		})) as HTMLInputElement;
		expect(search.value).toBe('summarize');
		const options = screen.getAllByRole('option');
		expect(options).toHaveLength(6);
		expect(options[0].textContent).toContain('item-1');
	});

	it('ranks alias matches ahead of text matches', async () => {
		render(ComposerSnippetPaletteTestHost);
		const search = await screen.findByRole('combobox', { name: 'Search' });

		await fireEvent.input(search, { target: { value: 'item-7' } });
		expect(screen.getAllByRole('option')[0].textContent).toContain('item-7');

		await fireEvent.input(search, { target: { value: 'review' } });
		const matches = screen.getAllByRole('option').map((option) => option.textContent);
		expect(matches.length).toBe(6);
		expect(matches[0]).toContain('item-0');
	});

	it('moves the highlight with arrow keys and tracks aria-activedescendant', async () => {
		render(ComposerSnippetPaletteTestHost);
		const search = (await screen.findByRole('combobox', { name: 'Search' })) as HTMLInputElement;
		search.focus();
		const firstOption = screen.getByRole('option', { name: /item-0/ });
		expect(firstOption.getAttribute('data-slot')).toBe('composer-snippet-option');
		expect(search.getAttribute('aria-activedescendant')).toBe(firstOption.id);

		await fireEvent.keyDown(search, { key: 'ArrowDown' });
		const secondOption = screen.getByRole('option', { name: /item-1(?![0-9])/ });
		expect(search.getAttribute('aria-activedescendant')).toBe(secondOption.id);
		expect(secondOption.getAttribute('aria-selected')).toBe('true');

		await fireEvent.keyDown(search, { key: 'ArrowUp' });
		expect(search.getAttribute('aria-activedescendant')).toBe(firstOption.id);

		const allOptions = screen.getAllByRole('option');
		await fireEvent.keyDown(search, { key: 'End' });
		expect(search.getAttribute('aria-activedescendant')).toBe(allOptions.at(-1)!.id);
		await fireEvent.keyDown(search, { key: 'Home' });
		expect(search.getAttribute('aria-activedescendant')).toBe(allOptions[0]!.id);
	});

	it('inserts the highlighted prompt with Enter and closes without cancel', async () => {
		render(ComposerSnippetPaletteTestHost);
		const search = (await screen.findByRole('combobox', { name: 'Search' })) as HTMLInputElement;
		search.focus();
		await fireEvent.keyDown(search, { key: 'ArrowDown' });
		await fireEvent.keyDown(search, { key: 'Enter' });

		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.getByTestId('selected-id').textContent).not.toBe('');
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');
	});

	it('ignores pointer entry when options appear beneath a stationary mouse and honors movement after keys', async () => {
		render(ComposerSnippetPaletteTestHost);
		const search = await screen.findByRole('combobox', { name: 'Search' });
		const hovered = screen.getByRole('option', { name: /item-3/ });

		await fireEvent.pointerEnter(hovered, { pointerType: 'mouse' });
		expect(screen.getByRole('option', { name: /item-0/ }).getAttribute('aria-selected')).toBe(
			'true',
		);

		await fireEvent.keyDown(search, { key: 'ArrowDown' });
		await fireEvent.pointerEnter(hovered, { pointerType: 'mouse' });
		expect(search.getAttribute('aria-activedescendant')).not.toBe(hovered.id);

		await fireEvent.pointerMove(hovered, { pointerType: 'mouse', clientX: 101, clientY: 100 });
		expect(search.getAttribute('aria-activedescendant')).toBe(hovered.id);
		expect(screen.getByRole('region', { name: 'Preview' }).textContent).toContain(
			'Summarize item 3',
		);
	});

	it('does not keyboard-select while loading or after catalog load failure', async () => {
		render(ComposerSnippetPaletteTestHost, { deferLoad: true });
		const search = await screen.findByRole('combobox', { name: 'Search' });
		await screen.findByText('Loading prompts and scripts...');

		await fireEvent.keyDown(search, { key: 'Enter' });
		expect(screen.getByTestId('selected-id').textContent).toBe('');
		expect(screen.getByTestId('palette-open').textContent).toBe('true');
		await fireEvent.click(screen.getByTestId('resolve-load'));
		await screen.findAllByRole('option');
		cleanup();

		render(ComposerSnippetPaletteTestHost, { failLoads: true });
		await screen.findByText('Prompts and scripts could not be loaded.');
		const failedSearch = await screen.findByRole('combobox', { name: 'Search' });
		await fireEvent.keyDown(failedSearch, { key: 'Enter' });
		expect(screen.getByTestId('selected-id').textContent).toBe('');
	});

	it('does not insert while composing or with Tab', async () => {
		render(ComposerSnippetPaletteTestHost);
		const search = (await screen.findByRole('combobox', { name: 'Search' })) as HTMLInputElement;
		search.focus();
		await fireEvent.keyDown(search, { key: 'Enter', isComposing: true });
		await fireEvent.keyDown(search, { key: 'Tab' });
		expect(screen.getByTestId('selected-id').textContent).toBe('');
		expect(screen.getByTestId('palette-open').textContent).toBe('true');
	});

	it('keeps the highlighted item across a snapshot refresh and updates preview strip', async () => {
		render(ComposerSnippetPaletteTestHost);
		const search = await screen.findByRole('combobox', { name: 'Search' });
		await fireEvent.keyDown(search, { key: 'ArrowDown' });
		const highlighted = screen.getByRole('option', { name: /item-1(?![0-9])/ });

		await fireEvent.click(screen.getByTestId('refresh-snapshot'));

		expect(search.getAttribute('aria-activedescendant')).toBe(highlighted.id);
		const preview = screen.getByRole('region', { name: 'Preview' });
		expect(preview.textContent).toContain('Summarize item 1');
		expect(preview.getAttribute('tabindex')).toBe('0');
	});

	it('hides the preview while the mobile keyboard needs the palette height', async () => {
		render(ComposerSnippetPaletteTestHost, { mobile: true, keyboardHeight: 320 });
		await screen.findByRole('option', { name: /item-0/ });
		expect(screen.queryByRole('region', { name: 'Preview' })).toBeNull();
	});

	it('shows kind icons and check icon only on scripts already in the chat selection, no badges or token chips', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			extraPreambles: [extraScript],
			inChatIds: [extraScript.id],
			firstTemplate: 'Chat {{chat_id}}: review {{arguments}} in {{project_path}}',
		});

		const scriptOption = await screen.findByRole('option', { name: /amp/ });
		expect(within(scriptOption).getByRole('img', { name: 'Script' })).toBeTruthy();
		expect(within(scriptOption).getByRole('img', { name: 'In this chat' })).toBeTruthy();
		expect(scriptOption.textContent).toContain('Script: garcon-amp · Delegate research');
		expect(scriptOption.querySelector('svg.lucide-code')).not.toBeNull();

		const promptOption = screen.getByRole('option', { name: /item-0/ });
		expect(within(promptOption).getByRole('img', { name: 'Prompt' })).toBeTruthy();
		expect(within(promptOption).queryByRole('img', { name: 'In this chat' })).toBeNull();
		expect(promptOption.querySelector('svg.lucide-file-text')).not.toBeNull();
		expect(within(promptOption).queryByLabelText(/placeholder/)).toBeNull();
	});

	it('attaches a script row through scriptAttach and closes without calling onInsert', async () => {
		render(ComposerSnippetPaletteTestHost, { count: 1, extraPreambles: [extraScript] });

		await fireEvent.click(await screen.findByRole('option', { name: /amp/ }));

		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.getByTestId('attached-ids').textContent).toBe(extraScript.id);
		expect(screen.getByTestId('selected-id').textContent).toBe('');
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');
	});

	it('inserts a plain prompt immediately on click without opening arguments step', async () => {
		render(ComposerSnippetPaletteTestHost, { count: 1 });
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));

		await waitFor(() => expect(screen.getByTestId('selected-id').textContent).not.toBe(''));
		expect(screen.getByTestId('selected-arguments').textContent).toBe('');
		expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull();
	});

	it('opens inline Arguments step prefilled with defaultArguments, live preview, Add and Back', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}} in {{project_path}}',
			firstDefaultArguments: 'staged changes',
		});
		const composer = screen.getByRole('textbox', { name: 'Composer prompt' });
		const option = await screen.findByRole('option', { name: /item-0/ });
		option.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));

		const input = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLInputElement;
		expect(screen.getByTestId('main-inert').textContent).toBe('true');
		await waitFor(() => expect(document.activeElement).toBe(input));
		expect(input.value).toBe('staged changes');
		expect(input.selectionStart).toBe(0);
		expect(input.selectionEnd).toBe('staged changes'.length);
		expect(document.querySelector('[data-slot="composer-arguments-preview"]')?.textContent).toBe(
			'Review staged changes in {{project_path}}',
		);

		await fireEvent.input(input, { target: { value: 'login page' } });
		expect(document.querySelector('[data-slot="composer-arguments-preview"]')?.textContent).toBe(
			'Review login page in {{project_path}}',
		);

		await fireEvent.click(screen.getByRole('button', { name: 'Back' }));
		const searchAgain = await screen.findByRole('combobox', { name: 'Search' });
		expect(searchAgain).toBeTruthy();
		await waitFor(() => expect(document.activeElement).toBe(searchAgain));
		expect(screen.getByTestId('palette-open').textContent).toBe('true');
		expect(screen.getByTestId('selected-id').textContent).toBe('');
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');

		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		const again = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLInputElement;
		expect(again.value).toBe('staged changes');

		await fireEvent.keyDown(again, { key: 'Enter', isComposing: true });
		await fireEvent.keyDown(again, { key: 'Enter', shiftKey: true });
		expect(screen.getByTestId('selected-id').textContent).toBe('');

		await fireEvent.keyDown(again, { key: 'Enter' });
		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.getByTestId('selected-arguments').textContent).toBe('staged changes');
		expect(document.activeElement).toBe(composer);
	});

	it('keeps multiline arguments in a growing textarea with Shift+Enter newline and Enter submit', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
			firstDefaultArguments: 'first line\nsecond line',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));

		const field = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLTextAreaElement;
		expect(field.tagName).toBe('TEXTAREA');
		expect(field.value).toBe('first line\nsecond line');

		await fireEvent.keyDown(field, { key: 'Enter', shiftKey: true });
		expect(screen.getByTestId('selected-id').textContent).toBe('');
		expect(screen.getByTestId('palette-open').textContent).toBe('true');

		await fireEvent.input(field, { target: { value: 'alpha line\nbeta line' } });
		expect(field.value).toBe('alpha line\nbeta line');
		await fireEvent.keyDown(field, { key: 'Enter' });

		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.getByTestId('selected-arguments').textContent).toBe('alpha line\nbeta line');
	});

	it('does not prompt for an escaped arguments marker', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Keep \\{{arguments}} literal',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		await waitFor(() => expect(screen.getByTestId('selected-id').textContent).not.toBe(''));
		expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull();
	});

	it('keeps over-limit arguments visible and prevents Add', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		const input = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLInputElement;
		await fireEvent.input(input, { target: { value: 'x'.repeat(32_001) } });

		expect(input.getAttribute('aria-invalid')).toBe('true');
		expect(screen.getByText('Arguments cannot exceed 32,000 characters.')).toBeTruthy();
		expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(true);
	});

	it('keeps arguments step open with typed value when insertion fails', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
			insertionResult: 'failed',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		const input = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLInputElement;
		await fireEvent.input(input, { target: { value: 'retry exactly' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));

		await waitFor(() =>
			expect(screen.getByTestId('selected-arguments').textContent).toBe('retry exactly'),
		);
		expect(screen.getByTestId('palette-open').textContent).toBe('true');
		expect(
			((await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLInputElement).value,
		).toBe('retry exactly');
	});

	it('keeps an edited arguments draft when the catalog snapshot refreshes', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
			firstDefaultArguments: 'saved default',
			refreshedDefaultArguments: 'new server default',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		const input = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLInputElement;
		await fireEvent.input(input, { target: { value: 'edited draft' } });
		await fireEvent.click(screen.getByTestId('refresh-snapshot'));
		expect(input.value).toBe('edited draft');
	});

	it('settles Escape in arguments step as a chain cancellation returning focus to composer', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
		});
		const composer = screen.getByRole('textbox', { name: 'Composer prompt' });
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		await screen.findByRole('textbox', { name: 'Arguments' });

		await fireEvent.keyDown(document.querySelector('[data-slot="dialog-content"]')!, {
			key: 'Escape',
		});

		await waitFor(() => expect(screen.getByTestId('cancel-count').textContent).toBe('1'));
		expect(screen.getByTestId('palette-open').textContent).toBe('false');
		await waitFor(() => expect(document.activeElement).toBe(composer));
	});

	it('reports cancel on dismissal without selection and never after a selection', async () => {
		render(ComposerSnippetPaletteTestHost);
		const composer = screen.getByRole('textbox', { name: 'Composer prompt' });
		await fireEvent.keyDown(await screen.findByRole('dialog', { name: 'Add to message' }), {
			key: 'Escape',
		});
		await waitFor(() => expect(screen.getByTestId('cancel-count').textContent).toBe('1'));
		expect(screen.getByTestId('palette-open').textContent).toBe('false');
		await waitFor(() => expect(document.activeElement).toBe(composer));
		cleanup();

		render(ComposerSnippetPaletteTestHost);
		await fireEvent.click(await screen.findByRole('option', { name: /item-3/ }));
		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');
	});

	it('closes the arguments step and palette when the interaction key changes', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		await screen.findByRole('textbox', { name: 'Arguments' });

		await fireEvent.click(screen.getByTestId('change-interaction-key'));

		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull();
		expect(screen.getByTestId('selected-id').textContent).toBe('');
	});

	it('shows the context hint as an informational banner and still allows inserting plain text', async () => {
		render(ComposerSnippetPaletteTestHost, { contextHint: 'Set a project path to add prompts' });
		await screen.findByText('Set a project path to add prompts');
		await fireEvent.click(screen.getByRole('option', { name: /item-0/ }));
		await waitFor(() => expect(screen.getByTestId('selected-id').textContent).not.toBe(''));
	});

	it('shows This chat button, opens library and Edit marked entry without cancel counts', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 2,
			inChatIds: ['a', 'b'],
			showThisChat: true,
		});

		await fireEvent.click(await screen.findByRole('button', { name: /This chat · 2/ }));
		await waitFor(() => expect(screen.getByTestId('this-chat-count').textContent).toBe('1'));
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');
		cleanup();

		render(ComposerSnippetPaletteTestHost, { count: 2 });
		await screen.findByRole('option', { name: /item-1/ });
		await fireEvent.keyDown(screen.getByRole('combobox', { name: 'Search' }), { key: 'ArrowDown' });
		await fireEvent.click(screen.getByRole('button', { name: 'Edit “item-1”' }));
		expect(screen.getByTestId('edit-id').textContent).toBe('00000000-0000-4000-8000-000000000101');
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');
		cleanup();

		render(ComposerSnippetPaletteTestHost, { count: 1 });
		await fireEvent.click(await screen.findByRole('button', { name: 'All prompts & scripts' }));
		await waitFor(() => expect(screen.getByTestId('library-count').textContent).toBe('1'));
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');
	});

	it('opens editor of row via touch pencil label', async () => {
		render(ComposerSnippetPaletteTestHost, { count: 2 });
		await fireEvent.click(await screen.findByRole('button', { name: 'Edit Title item 1' }));
		await waitFor(() =>
			expect(screen.getByTestId('edit-id').textContent).toBe(
				'00000000-0000-4000-8000-000000000101',
			),
		);
		expect(screen.getByTestId('cancel-count').textContent).toBe('0');
	});

	it('shows empty search state as Nothing found', async () => {
		render(ComposerSnippetPaletteTestHost);
		const search = await screen.findByRole('combobox', { name: 'Search' });
		await fireEvent.input(search, { target: { value: 'zzz-no-match' } });
		await screen.findByText('Nothing found');
	});

	it('disables Back and makes field read-only while insert runs', async () => {
		const pending: Array<(value: 'inserted' | 'failed') => void> = [];
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
			firstDefaultArguments: 'staged',
			onInsertOverride: () => new Promise<'inserted' | 'failed'>((resolve) => { pending.push(resolve); }),
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		const input = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLTextAreaElement;
		await fireEvent.input(input, { target: { value: 'original args' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));

		await waitFor(() => expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(true));
		expect((screen.getByRole('button', { name: 'Back' }) as HTMLButtonElement).disabled).toBe(true);
		expect(input.readOnly).toBe(true);
		expect(input.value).toBe('original args');

		pending[0]('inserted');
		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
	});

	it('disables Add while insert runs and keeps arguments until it succeeds', async () => {
		const pending: Array<(value: 'inserted' | 'failed') => void> = [];
		let calls = 0;
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
			firstDefaultArguments: 'staged',
			onInsertOverride: () => {
				calls += 1;
				return new Promise<'inserted' | 'failed'>((resolve) => { pending.push(resolve); });
			},
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		const input = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLTextAreaElement;
		await fireEvent.input(input, { target: { value: 'my fix' } });
		const add = screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement;

		await fireEvent.click(add);
		expect(calls).toBe(1);
		expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(true);
		expect((screen.getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value).toBe('my fix');
		await fireEvent.keyDown(screen.getByRole('textbox', { name: 'Arguments' }), { key: 'Enter' });
		expect(calls).toBe(1);

		pending[0]('failed');
		await waitFor(() => expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(false));
		expect((screen.getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value).toBe('my fix');
		expect(screen.getByTestId('palette-open').textContent).toBe('true');

		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(calls).toBe(2);
		pending[1]('inserted');
		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull();
	});


	it('prefills arguments from unknown-alias words and inserts exactly the edited field text', async () => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate: 'Review {{arguments}}',
			firstDefaultArguments: 'the default',
			words: 'login',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		const field = (await screen.findByRole('textbox', { name: 'Arguments' })) as HTMLTextAreaElement;
		expect(field.value).toBe('login');
		expect(document.querySelector('[data-slot="composer-arguments-preview"]')?.textContent).toBe('Review login');

		await fireEvent.input(field, { target: { value: 'edited words' } });
		expect(document.querySelector('[data-slot="composer-arguments-preview"]')?.textContent).toBe('Review edited words');
		await fireEvent.keyDown(field, { key: 'Enter' });
		await waitFor(() => expect(screen.getByTestId('palette-open').textContent).toBe('false'));
		expect(screen.getByTestId('selected-arguments').textContent).toBe('edited words');
	});

	it.each([
		['fills the arguments', 'Review {{arguments}}'],
		['are handed over without an arguments place', 'Write a changelog entry'],
	])('words typed after an unknown alias %s', async (_name, firstTemplate) => {
		render(ComposerSnippetPaletteTestHost, {
			count: 1,
			firstTemplate,
			firstDefaultArguments: 'the default',
			words: 'the login page',
		});
		await fireEvent.click(await screen.findByRole('option', { name: /item-0/ }));
		if (firstTemplate.includes('{{arguments}}')) {
			const field = await screen.findByRole('textbox', { name: 'Arguments' });
			expect((field as HTMLTextAreaElement).value).toBe('the login page');
			await fireEvent.keyDown(field, { key: 'Enter' });
		}
		await waitFor(() =>
			expect(screen.getByTestId('selected-arguments').textContent).toBe('the login page'),
		);
	});

});
