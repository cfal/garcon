import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { goto } from '$app/navigation';
import { startLanguage } from '$lib/i18n/language';
import * as m from '$lib/paraglide/messages.js';
import { BROWSER_LOGOUT_CLEANUP_KEY } from '$lib/utils/browser-data-lifetime';
import { LOCAL_STORAGE_KEYS, getLocalStorageItem } from '$lib/utils/local-persistence';
import SetupLanguage from '../SetupLanguage.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn<typeof goto>() }));

const assign = vi.fn<Location['assign']>();

beforeEach(() => {
	localStorage.clear();
	vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['en-US']);
	vi.spyOn(window.location, 'assign').mockImplementation(assign);
	startLanguage();
	render(SetupLanguage, { next: '/setup?step=account' });
});

afterEach(() => {
	cleanup();
	localStorage.clear();
	vi.restoreAllMocks();
	vi.clearAllMocks();
});

const choice = (name: string) => screen.getByRole<HTMLInputElement>('radio', { name });

it('lists Automatic with the detected language, then every language by its own name', () => {
	const rows = screen.getAllByRole('radio').map((radio) => radio.closest('label')?.textContent);
	expect(rows.map((text) => text?.trim().replace(/\s+/g, ' '))).toEqual([
		'Automatic English',
		'English',
		'简体中文',
		'繁體中文',
		'日本語',
		'Tiếng Việt',
		'Español',
	]);
	expect(choice('Automatic English').checked).toBe(true);
});

it('shows the title and button in the highlighted language', async () => {
	await fireEvent.click(choice('日本語'));
	expect(
		screen.getByRole('heading', { name: m.auth_setup_title({}, { locale: 'ja' }) }),
	).toBeTruthy();
	expect(
		screen.getByRole('group', { name: m.settings_language({}, { locale: 'ja' }) }),
	).toBeTruthy();
	expect(
		screen.getByRole('button', { name: m.onboarding_continue({}, { locale: 'ja' }) }),
	).toBeTruthy();
	expect(getLocalStorageItem(LOCAL_STORAGE_KEYS.language)).toBeNull();
});

it('continues without a reload when the language stays the same', async () => {
	await fireEvent.click(screen.getByRole('button', { name: m.onboarding_continue() }));
	expect(goto).toHaveBeenCalledExactlyOnceWith('/setup?step=account');
	expect(assign).not.toHaveBeenCalled();
	expect(getLocalStorageItem(LOCAL_STORAGE_KEYS.language)).toBeNull();
});

it('saves a new language and loads the next step in it', async () => {
	await fireEvent.click(choice('Español'));
	await fireEvent.click(
		screen.getByRole('button', { name: m.onboarding_continue({}, { locale: 'es' }) }),
	);
	expect(getLocalStorageItem(LOCAL_STORAGE_KEYS.language)).toBe('es');
	expect(assign).toHaveBeenCalledExactlyOnceWith('/setup?step=account');
	expect(goto).not.toHaveBeenCalled();
});

it('stays on the page when the choice cannot be saved', async () => {
	localStorage.setItem(
		BROWSER_LOGOUT_CLEANUP_KEY,
		JSON.stringify({ epoch: 'blocked', deadline: Date.now() + 5_000 }),
	);
	await fireEvent.click(choice('Español'));
	await fireEvent.click(
		screen.getByRole('button', { name: m.onboarding_continue({}, { locale: 'es' }) }),
	);
	expect(screen.getByRole('alert').textContent).toContain(
		m.settings_language_save_failed({}, { locale: 'es' }),
	);
	expect(assign).not.toHaveBeenCalled();
	expect(goto).not.toHaveBeenCalled();
});
