import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { goto } from '$app/navigation';
import * as m from '$lib/paraglide/messages.js';
import type { AuthStore, AuthResult } from '$lib/stores/auth.svelte.js';
import Setup from './+page.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn<typeof goto>() }));
vi.mock('$app/paths', () => ({ resolve: (path: string) => '/tools' + path }));
const auth = { register: vi.fn<AuthStore['register']>() } satisfies Pick<AuthStore, 'register'>;
vi.mock('$lib/context', () => ({ getAuth: () => auth }));

afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

async function fill(username = ' user ', password = 'password', confirm = password) {
	render(Setup);
	for (const [label, value] of [
		[m.auth_login_username(), username],
		[m.auth_login_password(), password],
		[m.auth_setup_confirm_password(), confirm],
	] as const) {
		await fireEvent.input(screen.getByLabelText(label), { target: { value } });
	}
	return screen.getByRole('button', { name: m.auth_setup_create_account() });
}

it.each([
	['user', 'password', 'different', m.auth_setup_errors_password_mismatch()],
	['  ', 'password', 'password', m.auth_setup_errors_username_required()],
	['x'.repeat(65), 'password', 'password', m.auth_setup_errors_username_too_long()],
	['user', 'short', 'short', m.auth_setup_errors_password_too_short()],
	['user', 'x'.repeat(129), 'x'.repeat(129), m.auth_setup_errors_password_too_long()],
] as const)('shows validation error %#', async (username, password, confirm, error) => {
	await fireEvent.click(await fill(username, password, confirm));
	expect(screen.getByText(error)).toBeTruthy();
	expect(auth.register).not.toHaveBeenCalled();
});

it.each(['Registration rejected', undefined])('allows retry after failure %s', async (error) => {
	auth.register.mockResolvedValue({ success: false, error });
	const button = await fill();
	await fireEvent.click(button);
	expect(screen.getByText(error ?? m.auth_setup_errors_registration_failed())).toBeTruthy();
	expect(button.hasAttribute('disabled')).toBe(false);
	expect(goto).not.toHaveBeenCalled();
});

it('disables repeat clicks until registration succeeds', async () => {
	const pending = Promise.withResolvers<AuthResult>();
	auth.register.mockReturnValue(pending.promise);
	const button = await fill();
	await fireEvent.click(button);
	expect(button.hasAttribute('disabled')).toBe(true);
	button.click();
	expect(auth.register).toHaveBeenCalledTimes(1);
	expect(auth.register).toHaveBeenCalledWith('user', 'password');
	expect(goto).not.toHaveBeenCalled();
	pending.resolve({ success: true });
	await vi.waitFor(() => expect(goto).toHaveBeenCalledWith('/tools/'));
});

it('offers the language picker on the setup page', () => {
	render(Setup);
	expect(screen.getByRole('combobox', { name: m.settings_language() })).toBeTruthy();
});
