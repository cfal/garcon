import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import WorkflowFixtureForm from '../WorkflowFixtureForm.svelte';

afterEach(cleanup);

describe('WorkflowFixtureForm', () => {
	it('names a decision field whose JSON contains null and submits once it is valid', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, {
			formId: 'decision-form',
			accepts: ['decision'],
			choices: [{ id: 'revise', fields: { notes: 'json', count: 'number' } }],
			submitLabel: 'Add',
			onsubmit,
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'notes (json)' }), {
			target: { value: '{"lines":[null]}' },
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'count (number)' }), { target: { value: '2' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(screen.getByRole('alert').textContent).toBe('The value for notes does not match its type.');
		expect(onsubmit).not.toHaveBeenCalled();
		await fireEvent.input(screen.getByRole('textbox', { name: 'notes (json)' }), {
			target: { value: '{"lines":["one"]}' },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(onsubmit).toHaveBeenCalledWith({
			decision: { choice: 'revise', fields: { notes: { lines: ['one'] }, count: 2 } },
		});
	});

	it('refuses signal data that contains null', async () => {
		const onsubmit = vi.fn();
		render(WorkflowFixtureForm, {
			formId: 'signal-form',
			accepts: ['signal'],
			choices: [],
			signals: { found: { label: 'text' } },
			submitLabel: 'Add',
			onsubmit,
		});
		await fireEvent.input(screen.getByRole('textbox', { name: 'Item key' }), { target: { value: 'item-1' } });
		await fireEvent.input(screen.getByRole('textbox', { name: 'Data (JSON object)' }), { target: { value: '{"label":null}' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Add' }));
		expect(screen.getByRole('alert').textContent).toBe(
			'Signal data cannot contain null or nest deeper than 32 levels.',
		);
		expect(onsubmit).not.toHaveBeenCalled();
	});
});
