import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import ScheduledPromptField from '../../scheduled-prompts/ScheduledPromptText.svelte';
import { createSnippetsStore } from '$lib/snippets/snippets-store.svelte';
import { createPreamblesStore } from '$lib/preambles/preambles-store.svelte';
vi.mock('$lib/context', async (original) => ({
	...(await original<typeof import('$lib/context')>()),
	getSnippets: () => createSnippetsStore(),
	getPreambles: () => createPreamblesStore(),
	getAppShell: () => ({}),
	getLocalSettings: () => ({ snippetTrigger: ';;' }),
}));

function renderField({
	prompt = 'Review this section',
	promptError = null,
}: { prompt?: string; promptError?: string | null } = {}) {
	const onPromptChange = vi.fn(),
		onPromptKeydown = vi.fn();
	const props = {
		form: {
			get prompt() {
				return prompt;
			},
			set prompt(text: string) {
				prompt = text;
				onPromptChange(text);
			},
			promptError,
			promptTransformPending: false,
			targetType: 'new-chat' as const,
		},
		snippetContext: null,
		snippetTrigger: '',
		snippetContextKey: '',
		onKeydown: onPromptKeydown,
	};
	return { ...render(ScheduledPromptField, props), props, onPromptChange, onPromptKeydown };
}
describe('ScheduledPromptField', () => {
	it('does not insert into a draft that changed while the variable menu was open', async () => {
		const { rerender, onPromptChange, props } = renderField();
		await fireEvent.click(screen.getByRole('button', { name: 'Insert variable' }));
		await rerender({ ...props, form: { ...props.form, prompt: 'A newer draft' } });
		await fireEvent.click(await screen.findByRole('menuitem', { name: /Current date \(UTC\)/ }));
		expect(onPromptChange).not.toHaveBeenCalled();
		expect((screen.getByRole('textbox', { name: 'Prompt' }) as HTMLTextAreaElement).value).toBe(
			'A newer draft',
		);
	});
	it.each(['chat_id', 'current_date', 'current_date_local'])(
		'inserts %s at the selection and restores the caret and focus',
		async (variable) => {
			const { onPromptChange } = renderField({ prompt: 'Review this section' });
			const textarea = screen.getByRole('textbox', { name: 'Prompt' }) as HTMLTextAreaElement;
			textarea.focus();
			textarea.setSelectionRange(7, 11);

			await fireEvent.click(screen.getByRole('button', { name: 'Insert variable' }));
			await fireEvent.click(
				await screen.findByRole('menuitem', { name: new RegExp(`\\{\\{${variable}\\}\\}`) }),
			);

			expect(onPromptChange).toHaveBeenCalledWith(`Review {{${variable}}} section`);
			expect(textarea.value).toBe(`Review {{${variable}}} section`);
			await waitFor(() => expect(document.activeElement).toBe(textarea));
			expect(textarea.selectionStart).toBe(`Review {{${variable}}}`.length);
			expect(textarea.selectionEnd).toBe(`Review {{${variable}}}`.length);
		},
	);

	it('marks invalid drafts and forwards shortcuts', async () => {
		const { onPromptKeydown } = renderField({
			prompt: '{{chat_id}}',
			promptError: 'The prompt is too long after chat IDs are inserted.',
		});
		const textarea = screen.getByRole('textbox', { name: 'Prompt' });

		expect(textarea.getAttribute('aria-invalid')).toBe('true');
		await fireEvent.keyDown(textarea, { key: 'Enter', ctrlKey: true });
		expect(onPromptKeydown).toHaveBeenCalledOnce();
	});
});
