import { settled } from 'svelte';
import { EditorView } from '@codemirror/view';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ExpandPreambleResponse, Preamble } from '$shared/preambles';
import { expandPreamble } from '$lib/api/preamble-expansion';
import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte';
import ScheduledPromptSnippetsTestHost from './ScheduledPromptSnippetsTestHost.svelte';

vi.mock('$lib/api/preamble-expansion', () => ({ expandPreamble: vi.fn() }));
const expand = vi.mocked(expandPreamble);

beforeAll(async () => {
	await import('$lib/workflows/source/workflow-editor-runtime.js');
});

const pathPrompt: Preamble = {
	id: '00000000-0000-4000-8000-0000000000c1',
	enabled: true,
	title: 'Path review',
	snippetShortName: 'path-review',
	content: 'Review {{arguments}} in {{project_path}}',
	defaultArguments: 'API',
	scope: { type: 'global' },
	agentIds: [],
	tagFilter: { mode: 'any', tags: [] },
	createdAt: '2026-01-01T00:00:00.000Z',
	updatedAt: '2026-01-01T00:00:00.000Z',
};

const localPrompt: Preamble = {
	...pathPrompt,
	id: '00000000-0000-4000-8000-0000000000c2',
	title: 'Local review',
	snippetShortName: 'local-only',
	content: 'Deferred {{arguments}} for {{chat_id}} on {{current_date}}',
	defaultArguments: 'checks',
};

const response: ExpandPreambleResponse = {
	success: true,
	sourceId: pathPrompt.id,
	sourceUpdatedAt: pathPrompt.updatedAt,
	contextProjectPath: '/repo',
	contextExecutorId: 'local',
	expandedText: 'Review API',
};

function renderEditor(initial: Preamble[] = [pathPrompt]) {
	let current = initial;
	const get = vi.fn(async () => ({ revision: 2, preambles: current }));
	const preambles = createPreamblesStore({ get });
	preambles.applySnapshot({ revision: 1, preambles: initial });
	render(ScheduledPromptSnippetsTestHost, { preambles });
	return {
		preambles,
		get,
		setCurrent: (next: Preamble[]) => {
			current = next;
		},
	};
}

async function openList() {
	await screen.findByRole('textbox', { name: 'Prompt' });
	await fireEvent.click(screen.getByRole('button', { name: 'Add a prompt' }));
	return screen.findByRole('dialog', { name: 'Add a prompt' });
}

async function openArguments(alias = 'path-review') {
	await openList();
	await fireEvent.click(await screen.findByRole('option', { name: new RegExp(alias) }));
	return screen.findByRole('textbox', { name: 'Arguments' });
}

async function clickAdd() {
	const dialog = screen.getByRole('dialog');
	await fireEvent.click(within(dialog).getByRole('button', { name: 'Add' }));
}

beforeEach(() => expand.mockReset());
afterEach(cleanup);

describe('scheduled prompt insert window interactions', () => {
	it('inserts eligible prompts locally without calling expandPreamble or showing Add button row', async () => {
		renderEditor([localPrompt]);
		await openArguments('local-only');
		await clickAdd();

		await waitFor(() =>
			expect(screen.getByTestId('prompt-draft').textContent).toBe(
				'Before Deferred checks for {{chat_id}} on {{current_date}}',
			),
		);
		expect(expand).not.toHaveBeenCalled();
	});

	it('makes scheduled editor editable at once on close during server expand and ignores late answer', async () => {
		const pending = Promise.withResolvers<ExpandPreambleResponse>();
		expand.mockReturnValueOnce(pending.promise);
		renderEditor();
		const prompt = await screen.findByRole('textbox', { name: 'Prompt' });
		const before = screen.getByTestId('prompt-draft').textContent;
		const field = await openArguments();
		await fireEvent.input(field, { target: { value: 'later' } });
		await clickAdd();
		await waitFor(() => expect(prompt.getAttribute('aria-readonly')).toBe('true'));

		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Close' }));
		await waitFor(() => expect(screen.queryByRole('textbox', { name: 'Arguments' })).toBeNull());
		expect(EditorView.findFromDOM(prompt)?.state.readOnly).toBe(false);

		pending.resolve({ ...response, expandedText: 'LATE SCHEDULED TEXT' });
		await settled();
		expect(screen.getByTestId('prompt-draft').textContent).toBe(before);

		await openArguments();
		expect((screen.getByRole('button', { name: 'Add' }) as HTMLButtonElement).disabled).toBe(false);
	});

	it('keeps Add a prompt open when path check finishes after opening', async () => {
		const plainScheduled: Preamble = {
			...pathPrompt,
			id: '00000000-0000-4000-8000-0000000000c9',
			title: 'Plain scheduled',
			snippetShortName: 'plain-sched',
			content: 'Plain scheduled body',
			defaultArguments: undefined,
		};
		const preambles = createPreamblesStore({ get: async () => ({ revision: 1, preambles: [plainScheduled] }) });
		preambles.applySnapshot({ revision: 1, preambles: [plainScheduled] });
		const { rerender } = render(ScheduledPromptSnippetsTestHost, { preambles, pathReady: false });
		await screen.findByRole('textbox', { name: 'Prompt' });
		await fireEvent.click(screen.getByRole('button', { name: 'Add a prompt' }));
		await screen.findByRole('dialog', { name: 'Add a prompt' });
		await rerender({ preambles, pathReady: true });
		const dialog = screen.queryByRole('dialog', { name: 'Add a prompt' });
		expect(dialog).not.toBeNull();
		await fireEvent.click(await screen.findByRole('option', { name: /plain-sched/ }));
		await waitFor(() => expect(screen.getByTestId('prompt-draft').textContent).toContain('Plain scheduled body'));
	});

	it('hides scripts and shows only prompts with Add a prompt title and button', async () => {
		const scriptP: Preamble = {
			...pathPrompt,
			id: '00000000-0000-4000-8000-0000000000c8',
			title: 'Amp script',
			snippetShortName: 'amp',
			script: 'preamble()',
			content: '',
		};
		renderEditor([pathPrompt, scriptP]);
		await openList();
		expect(screen.getByRole('dialog', { name: 'Add a prompt' })).toBeTruthy();
		expect(screen.queryByRole('option', { name: /amp/ })).toBeNull();
		expect(screen.getByRole('option', { name: /path-review/ })).toBeTruthy();
		expect(screen.queryByRole('button', { name: /This chat/ })).toBeNull();
	});

	it('keeps arguments and retries with the refreshed prompt after a delayed expansion', async () => {
		const env = renderEditor();
		let resolve!: (value: ExpandPreambleResponse) => void;
		expand.mockImplementationOnce(() => new Promise((done) => (resolve = done)));
		await openArguments('path-review');
		await clickAdd();
		await waitFor(() => expect(expand).toHaveBeenCalledOnce());

		const updated = {
			...pathPrompt,
			updatedAt: '2026-01-02T00:00:00.000Z',
			defaultArguments: 'updated',
		};
		const refresh = Promise.withResolvers<{ revision: number; preambles: Preamble[] }>();
		env.get.mockReturnValueOnce(refresh.promise);
		resolve({ ...response, sourceUpdatedAt: updated.updatedAt });

		await screen.findByText('That prompt changed. Select it again.');
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect((screen.getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value).toBe('API');
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before ');
		await waitFor(() => expect(env.get).toHaveBeenCalledOnce());
		const add = screen.getByRole<HTMLButtonElement>('button', { name: 'Add' });
		expect(add.disabled).toBe(true);
		refresh.resolve({ revision: 2, preambles: [updated] });
		await waitFor(() => expect(add.disabled).toBe(false));

		expand.mockResolvedValueOnce({ ...response, sourceUpdatedAt: updated.updatedAt });
		await clickAdd();
		await waitFor(() =>
			expect(screen.getByTestId('prompt-draft').textContent).toBe('Before Review API'),
		);
	});

	it('shows expansion failure inside the open arguments step and preserves edits', async () => {
		renderEditor();
		expand.mockRejectedValueOnce(new Error('Path unavailable'));
		const input = (await openArguments()) as HTMLInputElement;
		await fireEvent.input(input, { target: { value: 'edited arguments' } });
		await clickAdd();

		await waitFor(() =>
			expect(within(screen.getByRole('dialog')).getByRole('alert').textContent).toBe(
				'Path unavailable',
			),
		);
		expect(
			(
				within(screen.getByRole('dialog')).getByRole('textbox', {
					name: 'Arguments',
				}) as HTMLInputElement
			).value,
		).toBe('edited arguments');
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before ');
	});

	it('preserves the ;; trigger across a failed arguments attempt and replaces it on retry', async () => {
		renderEditor();
		expand.mockRejectedValueOnce(new Error('Temporary outage')).mockResolvedValueOnce({
			...response,
			expandedText: 'Review fixed in /repo',
		});
		const prompt = await screen.findByRole('textbox', { name: 'Prompt' });
		const view = EditorView.findFromDOM(prompt)!;
		view.dispatch({
			changes: { from: 7, insert: ';;' },
			selection: { anchor: 9 },
			userEvent: 'input.type',
		});
		const palette = await screen.findByRole('dialog', { name: 'Add a prompt' });
		await fireEvent.click(within(palette).getByRole('option', { name: /path-review/ }));
		const field = (await screen.findByRole('textbox', {
			name: 'Arguments',
		})) as HTMLTextAreaElement;
		await fireEvent.input(field, { target: { value: 'fixed' } });
		await clickAdd();
		await waitFor(() =>
			expect(within(screen.getByRole('dialog')).getByRole('alert').textContent).toBe(
				'Temporary outage',
			),
		);
		await clickAdd();
		await waitFor(() =>
			expect(screen.getByTestId('prompt-draft').textContent).toBe('Before Review fixed in /repo'),
		);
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
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
			view.dispatch({
				changes: { from: 8, to: 9, insert: ';' },
				selection: { anchor: 9 },
				userEvent: 'input.type',
			});
			expect(await screen.findByRole('dialog', { name: 'Add a prompt' })).toBeTruthy();
		},
	);

	it('keeps arguments when the loaded prompt changes before local expansion', async () => {
		const { preambles, setCurrent } = renderEditor([localPrompt]);
		await openArguments('local-only');
		await fireEvent.input(screen.getByRole('textbox', { name: 'Arguments' }), {
			target: { value: 'draft arguments' },
		});

		const updated = {
			...localPrompt,
			content: 'Updated {{arguments}}',
			updatedAt: '2026-01-02T00:00:00.000Z',
		};
		setCurrent([updated]);
		preambles.applySnapshot({ revision: 2, preambles: [updated] });
		await clickAdd();

		expect(await screen.findByText('That prompt changed. Select it again.')).toBeTruthy();
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect((screen.getByRole('textbox', { name: 'Arguments' }) as HTMLTextAreaElement).value).toBe('draft arguments');
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before ');
		expect(expand).not.toHaveBeenCalled();
		await waitFor(() =>
			expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add' }).disabled).toBe(false),
		);
		await clickAdd();
		await waitFor(() =>
			expect(screen.getByTestId('prompt-draft').textContent).toBe('Before Updated draft arguments'),
		);
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});
});

it('inserts a CRLF prompt at the end of the scheduled text', async () => {
	renderEditor([{ ...localPrompt, content: 'One\r\nTwo{{arguments}}' }]);
	await openArguments('local-only');
	await clickAdd();
	await waitFor(() =>
		expect(screen.getByTestId('prompt-draft').textContent).toBe('Before One\nTwochecks'),
	);
});

it('replaces a typed trigger even when the expansion is empty', async () => {
	renderEditor([{ ...localPrompt, content: '{{arguments}}', defaultArguments: '' }]);
	const prompt = await screen.findByRole('textbox', { name: 'Prompt' });
	const view = EditorView.findFromDOM(prompt)!;
	view.dispatch({
		changes: { from: 7, insert: ';;' },
		selection: { anchor: 9 },
		userEvent: 'input.type',
	});
	await openList();
	await fireEvent.click(await screen.findByRole('option', { name: /local-only/ }));
	await screen.findByRole('textbox', { name: 'Arguments' });
	await clickAdd();
	await waitFor(() => expect(screen.getByTestId('prompt-draft').textContent).toBe('Before '));
});
