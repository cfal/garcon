import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import { blockBrowserStorage } from '../../test/block-browser-storage';
import Login from './+page.svelte';

vi.mock('$lib/context', () => ({
	getAuth: () => ({ login: vi.fn() }),
	getOptionalTransientLayers: () => undefined,
}));

afterEach(() => {
	cleanup();
	localStorage.clear();
});

async function openLanguageMenu(): Promise<void> {
	await fireEvent.keyDown(screen.getByRole('button', { name: m.settings_language() }), {
		key: 'Enter',
	});
}

it('says so when a language cannot be saved and keeps the old one', async () => {
	blockBrowserStorage();
	render(Login);
	expect(screen.queryByRole('alert')).toBeNull();
	await openLanguageMenu();
	await fireEvent.click(await screen.findByRole('menuitemradio', { name: 'Español' }));
	expect(screen.getByRole('alert').textContent).toBe(m.settings_language_save_failed());
	await vi.waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	await openLanguageMenu();
	expect(
		await screen.findByRole('menuitemradio', {
			name: m.settings_language_automatic(),
			checked: true,
		}),
	).toBeTruthy();
});
