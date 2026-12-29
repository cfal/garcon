import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import { BROWSER_LOGOUT_CLEANUP_KEY } from '$lib/utils/browser-data-lifetime';
import Login from './+page.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/state', () => ({ page: { url: new URL('https://example.test/login') } }));
vi.mock('$lib/context', () => ({
	getAuth: () => ({ login: vi.fn() }),
	getOptionalTransientLayers: () => undefined,
}));

afterEach(() => {
	cleanup();
	localStorage.clear();
});

it('says so when a language picked on the sign-in page cannot be saved', async () => {
	localStorage.setItem(
		BROWSER_LOGOUT_CLEANUP_KEY,
		JSON.stringify({ epoch: 'blocked', deadline: Date.now() + 5_000 }),
	);
	render(Login);
	expect(screen.queryByRole('alert')).toBeNull();
	await fireEvent.keyDown(screen.getByRole('button', { name: m.settings_language() }), {
		key: 'Enter',
	});
	await fireEvent.click(await screen.findByRole('menuitemradio', { name: 'Español' }));
	expect(screen.getByRole('alert').textContent).toBe(m.settings_language_save_failed());
});
