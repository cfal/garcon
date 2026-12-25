import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';

vi.mock('$lib/context', () => ({
	getAuth: () => ({
		login: vi.fn(async () => ({ success: true })),
	}),
}));

const SignInForm = (await import('../SignInForm.svelte')).default;

describe('SignInForm', () => {
	it('moves focus between username and password on Tab and Shift+Tab', async () => {
		render(SignInForm);
		const username = screen.getByLabelText('Username');
		const password = screen.getByLabelText('Password');

		username.focus();
		const forward = new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true });
		await fireEvent(username, forward);
		expect(forward.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(password);

		const backward = new KeyboardEvent('keydown', {
			key: 'Tab',
			shiftKey: true,
			bubbles: true,
			cancelable: true,
		});
		await fireEvent(password, backward);
		expect(backward.defaultPrevented).toBe(true);
		expect(document.activeElement).toBe(username);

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
