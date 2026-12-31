import { EditorView } from '@codemirror/view';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ExpandSnippetResponse, Snippet } from '$shared/snippets';
import { expandSnippet } from '$lib/api/snippets';
import { createSnippetsStore } from '$lib/snippets/snippets-store.svelte';
import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte';
import ScheduledPromptSnippetsTestHost from './ScheduledPromptSnippetsTestHost.svelte';

vi.mock('$lib/api/snippets', () => ({ expandSnippet: vi.fn() }));
const expand = vi.mocked(expandSnippet);
const snippet: Snippet = {
	id: 'review',
	shortName: 'review',
	template: 'Review {{arguments}} in {{project_path}}',
	defaultArguments: 'API',
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};
const localSnippet: Snippet = {
	id: 'local-only',
	shortName: 'local-only',
	template: 'Deferred {{arguments}} for {{chat_id}} on {{current_date}}',
	defaultArguments: 'checks',
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};
const response: ExpandSnippetResponse = {
	success: true,
	source: 'snippet',
	sourceId: snippet.id,
	sourceUpdatedAt: snippet.updatedAt,
	shortName: snippet.shortName,
	contextProjectPath: '/repo',
	contextExecutorId: 'local',
	expandedText: 'Review API',
};

function renderEditor(items: Snippet[] = [snippet]) {
	const getSnippets = vi.fn(async () => ({ revision: 1, snippets: items }));
	const getPreambles = vi.fn(async () => ({ revision: 0, preambles: [] }));
	const snippets = createSnippetsStore({ get: getSnippets });
	const preambles = createPreamblesStore({ get: getPreambles });
	render(ScheduledPromptSnippetsTestHost, { snippets, preambles });
	return { snippets, getSnippets, getPreambles };
}

async function openArguments(shortName = 'review') {
	const prompt = await screen.findByRole('textbox', { name: 'Prompt' });
	const view = EditorView.findFromDOM(prompt)!;
	view.dispatch({ selection: { anchor: view.state.doc.length } });
	await fireEvent.click(screen.getByRole('button', { name: 'Snippets' }));
	await fireEvent.click(await screen.findByRole('option', { name: new RegExp(`^${shortName}`) }));
	return screen.findByRole('dialog', { name: `Arguments for /snippet ${shortName}` });
}

beforeEach(() => expand.mockReset());
afterEach(cleanup);

describe('scheduled prompt snippet interactions', () => {
	it('inserts eligible snippets locally without calling expandSnippet', async () => {
		renderEditor([localSnippet]);
		await openArguments('local-only');
		await fireEvent.click(screen.getByRole('button', { name: 'Insert snippet' }));

		await waitFor(() =>
			expect(screen.getByTestId('prompt-draft').textContent).toBe(
				'Before Deferred checks for {{chat_id}} on {{current_date}}',
			),
		);
		expect(expand).not.toHaveBeenCalled();
	});

	it('closes stale arguments and refreshes the changed catalog after a delayed expansion', async () => {
		const { snippets, getSnippets, getPreambles } = renderEditor();
		let resolve!: (value: ExpandSnippetResponse) => void;
		expand.mockImplementationOnce(() => new Promise((done) => (resolve = done)));
		await openArguments();
		await fireEvent.click(screen.getByRole('button', { name: 'Insert snippet' }));
		await waitFor(() => expect(expand).toHaveBeenCalledOnce());

		const updated = {
			...snippet,
			updatedAt: '2026-01-02T00:00:00.000Z',
			defaultArguments: 'updated',
		};
		getSnippets.mockResolvedValue({ revision: 2, snippets: [updated] });
		snippets.applySnapshot({ revision: 2, snippets: [updated] });
		resolve({ ...response, sourceUpdatedAt: updated.updatedAt });

		await screen.findByText(/That snippet changed/);
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before ');
		await waitFor(() => expect(getSnippets).toHaveBeenCalledTimes(2));
		expect(getPreambles).toHaveBeenCalledOnce();

		await openArguments();
		expect((screen.getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value).toBe(
			'updated',
		);
		expand.mockResolvedValueOnce({ ...response, sourceUpdatedAt: updated.updatedAt });
		await fireEvent.click(screen.getByRole('button', { name: 'Insert snippet' }));
		await waitFor(() =>
			expect(screen.getByTestId('prompt-draft').textContent).toBe('Before Review API'),
		);
	});

	it('shows retryable expansion failures inside the reopened arguments dialog and preserves edits', async () => {
		renderEditor();
		expand.mockRejectedValueOnce(new Error('Path unavailable'));
		await openArguments();
		await fireEvent.input(screen.getByRole('textbox', { name: 'Arguments' }), {
			target: { value: 'edited arguments' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Insert snippet' }));

		const dialog = await screen.findByRole('dialog', { name: 'Arguments for /snippet review' });
		expect(within(dialog).getByRole('alert').textContent).toBe('Path unavailable');
		expect(
			(within(dialog).getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value,
		).toBe('edited arguments');
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before ');
	});

	it.each(['input.paste', 'input.type.compose'])(
		'ignores %s when detecting snippet triggers',
		async (userEvent) => {
			renderEditor();
			const prompt = await screen.findByRole('textbox', { name: 'Prompt' });
			const view = EditorView.findFromDOM(prompt)!;
			view.dispatch({
				changes: { from: 7, insert: ';;' },
				selection: { anchor: 9 },
				userEvent,
			});
			await waitFor(() => expect(screen.getByTestId('prompt-draft').textContent).toBe('Before ;;'));
			expect(screen.queryByRole('dialog')).toBeNull();
			view.dispatch({
				changes: { from: 8, to: 9, insert: ';' },
				selection: { anchor: 9 },
				userEvent: 'input.type',
			});
			expect(await screen.findByRole('dialog', { name: 'Insert Snippet' })).toBeTruthy();
		},
	);

	it('cancels stale arguments locally when the loaded catalog changed or deleted the snippet', async () => {
		const { snippets } = renderEditor([localSnippet]);
		await openArguments('local-only');
		await fireEvent.input(screen.getByRole('textbox', { name: 'Arguments' }), {
			target: { value: 'draft arguments' },
		});

		snippets.applySnapshot({
			revision: 2,
			snippets: [
				{
					...localSnippet,
					template: 'Updated {{arguments}}',
					updatedAt: '2026-01-02T00:00:00.000Z',
				},
			],
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Insert snippet' }));

		expect(await screen.findByText(/That snippet changed/)).toBeTruthy();
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before ');
		expect(expand).not.toHaveBeenCalled();
	});
});

it('inserts a CRLF snippet at the end of the prompt', async () => {
	renderEditor([{ ...localSnippet, template: 'One\r\nTwo{{arguments}}' }]);
	await openArguments('local-only');
	await fireEvent.click(screen.getByRole('button', { name: 'Insert snippet' }));
	await waitFor(() =>
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before One\nTwochecks'),
	);
});

it('replaces a typed trigger even when the expansion is empty', async () => {
	renderEditor([{ ...localSnippet, template: '{{arguments}}', defaultArguments: '' }]);
	const prompt = await screen.findByRole('textbox', { name: 'Prompt' });
	const view = EditorView.findFromDOM(prompt)!;
	view.dispatch({
		changes: { from: 7, insert: ';;' },
		selection: { anchor: 9 },
		userEvent: 'input.type',
	});
	await fireEvent.click(await screen.findByRole('option', { name: /^local-only/ }));
	await screen.findByRole('dialog', { name: 'Arguments for /snippet local-only' });
	await fireEvent.click(screen.getByRole('button', { name: 'Insert snippet' }));
	await waitFor(() => expect(screen.getByTestId('prompt-draft').textContent).toBe('Before '));
});
