import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { startLanguage } from '$lib/i18n/language';
import * as m from '$lib/paraglide/messages.js';
import { BROWSER_LOGOUT_CLEANUP_KEY } from '$lib/utils/browser-data-lifetime';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import LanguageMenu from '../LanguageMenu.svelte';

const reload = vi.fn<Location['reload']>();
const onSave = vi.fn<(saved: boolean) => void>();

beforeEach(() => {
	localStorage.clear();
	vi.spyOn(window.location, 'reload').mockImplementation(reload);
	startLanguage();
	render(LanguageMenu, { onSave });
});

afterEach(() => {
	cleanup();
	localStorage.clear();
	vi.restoreAllMocks();
	vi.clearAllMocks();
});

async function openMenu(): Promise<HTMLElement[]> {
	await fireEvent.keyDown(screen.getByRole('button', { name: m.settings_language() }), {
		key: 'Enter',
	});
	return await screen.findAllByRole('menuitemradio');
}

it('opens from an icon and marks the current choice', async () => {
	expect(screen.getByRole('button', { name: m.settings_language() }).textContent.trim()).toBe('');
	const items = await openMenu();
	expect(items.map((item) => item.textContent.trim())).toEqual([
		'Automatic',
		'English',
		'简体中文',
		'繁體中文',
		'日本語',
		'Tiếng Việt',
		'Español',
	]);
	expect(items.map((item) => item.getAttribute('aria-checked'))).toEqual([
		'true',
		...Array<string>(6).fill('false'),
	]);
	expect(items.map((item) => item.querySelectorAll('svg').length)).toEqual([1, 0, 0, 0, 0, 0, 0]);
});

it('saves a language and reloads', async () => {
	await openMenu();
	await fireEvent.click(screen.getByRole('menuitemradio', { name: '日本語' }));
	expect(localStorage.getItem(LOCAL_STORAGE_KEYS.language)).toBe('ja');
	expect(reload).toHaveBeenCalledOnce();
	expect(onSave).toHaveBeenCalledExactlyOnceWith(true);
});

it('reports a choice that cannot be saved and keeps the old one', async () => {
	localStorage.setItem(
		BROWSER_LOGOUT_CLEANUP_KEY,
		JSON.stringify({ epoch: 'blocked', deadline: Date.now() + 5_000 }),
	);
	await openMenu();
	await fireEvent.click(screen.getByRole('menuitemradio', { name: '日本語' }));
	expect(onSave).toHaveBeenCalledExactlyOnceWith(false);
	expect(reload).not.toHaveBeenCalled();
	await vi.waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
	const [automatic] = await openMenu();
	expect(automatic.getAttribute('aria-checked')).toBe('true');
});
