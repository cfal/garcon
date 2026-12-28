import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

vi.mock('$lib/context', () => ({
	getAuth: () => ({
		login: vi.fn(async () => ({ success: true })),
	}),
}));

const SignInForm = (await import('../SignInForm.svelte')).default;

describe('SignInForm', () => {
	it('moves focus and selects existing text between username and password on Tab and Shift+Tab', async () => {
		render(SignInForm);
		const username = screen.getByLabelText('Username') as HTMLInputElement;
		const password = screen.getByLabelText('Password') as HTMLInputElement;
		await fireEvent.input(username, { target: { value: 'admin-typo' } });
		await fireEvent.input(password, { target: { value: 'secret-pass' } });

		username.focus();
		username.setSelectionRange(10, 10);
		const forward = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
		await fireEvent(username, forward);
		expect(forward.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(password);
		expect(password.selectionStart).toBe(0);
		expect(password.selectionEnd).toBe('secret-pass'.length);

		const backward = new KeyboardEvent('keydown', {
			key: 'Tab',
			shiftKey: true,
			bubbles: true,
			cancelable: true,
		});
		await fireEvent(password, backward);
		expect(backward.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(username);
		expect(username.selectionStart).toBe(0);
		expect(username.selectionEnd).toBe('admin-typo'.length);

		const modified = new KeyboardEvent('keydown', {
			key: 'Tab',
			ctrlKey: true,
			bubbles: true,
			cancelable: true,
		});
		await fireEvent(username, modified);
		expect(modified.defaultPrevented).toBe(false);
		expect(document.activeElement).toBe(username);
	});
});
