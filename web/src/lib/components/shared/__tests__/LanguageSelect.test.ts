import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import { locales } from '$lib/paraglide/runtime.js';
import { startLanguage } from '$lib/i18n/language';
import { BROWSER_LOGOUT_CLEANUP_KEY } from '$lib/utils/browser-data-lifetime';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import LanguageSelect from '../LanguageSelect.svelte';

beforeEach(() => {
	localStorage.clear();
	startLanguage();
});

afterEach(() => {
	cleanup();
	localStorage.clear();
	vi.restoreAllMocks();
});

it('lists every language by its own name and saves the choice before reloading', async () => {
	const saved: (string | null)[] = [];
	vi.spyOn(window.location, 'reload').mockImplementation(() => {
		saved.push(localStorage.getItem(LOCAL_STORAGE_KEYS.language));
	});
	render(LanguageSelect, { id: 'language', 'aria-label': 'Language' });
	const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Language' });

	expect(select.value).toBe('auto');
	expect([...select.options].map((option) => option.textContent)).toEqual([
		'Automatic', 'English', '简体中文', '繁體中文', '日本語', 'Tiếng Việt', 'Español',
	]);
	expect([...select.options].slice(1).map((option) => option.lang)).toEqual([...locales]);

	await fireEvent.change(select, { target: { value: 'ja' } });
	expect(saved).toEqual(['ja']);
});

it('shows the new choice and line when the page stays and clears them by choosing the applied language', async () => {
	const reload = vi.spyOn(window.location, 'reload').mockImplementation(() => {});
	render(LanguageSelect, { id: 'language', 'aria-label': 'Language' });
	const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Language' });

	await fireEvent.change(select, { target: { value: 'ja' } });
	expect(reload).toHaveBeenCalledOnce();
	expect(select.value).toBe('ja');
	expect(localStorage.getItem(LOCAL_STORAGE_KEYS.language)).toBe('ja');
	expect(screen.getByText(m.settings_language_reload_needed())).toBeTruthy();

	await fireEvent.change(select, { target: { value: 'auto' } });
	expect(reload).toHaveBeenCalledOnce();
	expect(select.value).toBe('auto');
	expect(localStorage.getItem(LOCAL_STORAGE_KEYS.language)).toBeNull();
	expect(screen.queryByText(m.settings_language_reload_needed())).toBeNull();
});

it('shows an inline error and restores the picker when saving fails', async () => {
	const reload = vi.spyOn(window.location, 'reload').mockImplementation(() => {});
	localStorage.setItem(
		BROWSER_LOGOUT_CLEANUP_KEY,
		JSON.stringify({ epoch: 'blocked', deadline: Date.now() + 5_000 }),
	);
	render(LanguageSelect, { id: 'language', 'aria-label': 'Language' });
	const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Language' });

	await fireEvent.change(select, { target: { value: 'ja' } });
	expect(reload).not.toHaveBeenCalled();
	expect(select.value).toBe('auto');
	expect(screen.getByRole('alert').textContent).toBe(m.settings_language_save_failed());
});

it('shows the line after another tab saves a language and reloads on the button', async () => {
	const reload = vi.spyOn(window.location, 'reload').mockImplementation(() => {});
	render(LanguageSelect, { id: 'language', 'aria-label': 'Language' });
	const select = screen.getByRole<HTMLSelectElement>('combobox', { name: 'Language' });

	localStorage.setItem(LOCAL_STORAGE_KEYS.language, 'es');
	window.dispatchEvent(new StorageEvent('storage', { key: LOCAL_STORAGE_KEYS.language }));
	await vi.waitFor(() => expect(screen.getByText(m.settings_language_reload_needed())).toBeTruthy());
	expect(select.value).toBe('es');
	expect(reload).not.toHaveBeenCalled();

	await fireEvent.click(screen.getByRole('button', { name: m.settings_language_reload() }));
	expect(reload).toHaveBeenCalledOnce();
});
