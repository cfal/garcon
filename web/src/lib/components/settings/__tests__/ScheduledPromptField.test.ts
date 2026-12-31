import * as runtime from '$lib/workflows/source/workflow-editor-runtime.js';
import { FileVimMode } from '$lib/files/editor/file-vim-mode.svelte.js';
import { WorkflowSourceBuffer } from '$lib/workflows/source/workflow-source-buffer.svelte.js';
import { getThemeProfile } from '$lib/theme/themes.js';
import { EditorView } from '@codemirror/view';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import ScheduledPromptField from '../../scheduled-prompts/ScheduledPromptText.svelte';
import { createSnippetsStore } from '$lib/snippets/snippets-store.svelte';
import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte';
vi.mock('$lib/context', async (original) => ({
	...(await original<typeof import('$lib/context')>()),
	getThemeRuntime: () => ({ profile: getThemeProfile('phosphor-light') }),
	getSnippets: () => createSnippetsStore(),
	getPreambles: () => createPreamblesStore(),
	getAppShell: () => ({}),
	getLocalSettings: () => ({ snippetTrigger: ';;' }),
}));

function renderField({
	prompt = 'Review this section',
	promptError = null,
	autofocus = false,
}: { autofocus?: boolean; prompt?: string; promptError?: string | null } = {}) {
	const onSave = vi.fn();
	const buffer = new WorkflowSourceBuffer('prompt.md', prompt);
	const props = {
		form: {
			buffer,
			get prompt() {
				return buffer.content;
			},
			promptError,
			promptTransformPending: false,
			targetType: 'new-chat' as const,
			snippetContext: null,
			snippetContextKey: '',
			executionPolicy: null,
		},
		autofocus,
		onSave,
	};
	const { rerender } = render(ScheduledPromptField, props);
	return { buffer, onSave, rerender };
}

afterEach(() => {
	vi.restoreAllMocks();
});

describe('ScheduledPromptField', () => {
	it('does not take focus when the viewport widens after opening', async () => {
		const { rerender } = renderField();
		const content = await screen.findByRole('textbox', { name: 'Prompt' });
		await rerender({ autofocus: true });
		expect(document.activeElement).not.toBe(content);
	});

	it('keeps focus on a field selected while the editor is loading', async () => {
		const name = document.createElement('input');
		document.body.append(name);
		onTestFinished(() => name.remove());
		renderField({ autofocus: true });
		name.focus();
		await screen.findByRole('textbox', { name: 'Prompt' });
		expect(document.activeElement).toBe(name);
	});
	it('disables insertions until the editor attaches and on load failure', async () => {
		vi.spyOn(runtime, 'createWorkflowEditor').mockImplementationOnce(() => {
			throw new Error('Missing editor');
		});
		renderField();
		const tools = () =>
			['Snippets', 'Insert variable'].map(
				(name) => screen.getByRole<HTMLButtonElement>('button', { name }).disabled,
			);
		expect(tools()).toEqual([true, true]);
		await screen.findByText(/Missing editor/);
		expect(tools()).toEqual([true, true]);
	});
	it('reports a Vim failure without offering to reload an unsaved prompt', async () => {
		vi.spyOn(FileVimMode.prototype, 'configure').mockImplementation(function (this: FileVimMode) {
			this.error = 'Missing Vim';
		});
		renderField();
		await screen.findByText('Vim mode could not load.');
		expect(screen.queryByRole('button', { name: 'Reload application' })).toBeNull();
	});
	it('does not insert into a draft that changed while the variable menu was open', async () => {
		const { buffer } = renderField();
		const content = await screen.findByRole('textbox', { name: 'Prompt' });
		await fireEvent.click(screen.getByRole('button', { name: 'Insert variable' }));
		buffer.replaceContent('A newer draft');
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Current date \(UTC\)/ }));

		await waitFor(() => expect(document.activeElement).toBe(content));
		expect(content.textContent).toBe('A newer draft');
	});
	it('appends a variable to text that was never focused', async () => {
		const { buffer } = renderField({ prompt: 'Review since ' });
		await screen.findByRole('textbox', { name: 'Prompt' });
		await fireEvent.click(screen.getByRole('button', { name: 'Insert variable' }));
		await fireEvent.click(await screen.findByRole('menuitem', { name: /\{\{current_date\}\}/ }));
		await waitFor(() => expect(buffer.content).toBe('Review since {{current_date}}'));
	});

	it.each(['chat_id', 'current_date', 'current_date_local'])(
		'inserts %s at the selection and restores the caret and focus',
		async (variable) => {
			const { buffer } = renderField({ prompt: 'Review this section' });
			const content = await screen.findByRole('textbox', { name: 'Prompt' });

			const view = EditorView.findFromDOM(content)!;
			view.dispatch({ selection: { anchor: 7, head: 11 } });

			await fireEvent.click(screen.getByRole('button', { name: 'Insert variable' }));
			await fireEvent.click(
				await screen.findByRole('menuitem', { name: new RegExp(`\\{\\{${variable}\\}\\}`) }),
			);

			expect(buffer.content).toBe(`Review {{${variable}}} section`);
			expect(content.textContent).toBe(`Review {{${variable}}} section`);
			await waitFor(() => expect(document.activeElement).toBe(content));
			expect(view.state.selection.main.from).toBe(`Review {{${variable}}}`.length);
			expect(view.state.selection.main.to).toBe(`Review {{${variable}}}`.length);
		},
	);

	it('marks invalid drafts and forwards shortcuts', async () => {
		const { onSave } = renderField({
			prompt: '{{chat_id}}',
			promptError: 'The prompt is too long after chat IDs are inserted.',
		});
		const content = await screen.findByRole('textbox', { name: 'Prompt' });

		expect(content.getAttribute('aria-invalid')).toBe('true');
		await fireEvent.keyDown(content, { key: 'Enter', ctrlKey: true });
		expect(onSave).toHaveBeenCalledOnce();
	});
});
