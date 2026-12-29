import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LANGUAGE_NAMES, startLanguage } from '$lib/i18n/language';
import * as m from '$lib/paraglide/messages.js';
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
		...Object.values(LANGUAGE_NAMES),
	]);
	expect(items.map((item) => item.getAttribute('aria-checked'))).toEqual([
		'true',
		...Array<string>(6).fill('false'),
	]);
});

it('saves a language and reloads', async () => {
	await openMenu();
	await fireEvent.click(screen.getByRole('menuitemradio', { name: '日本語' }));
	expect(localStorage.getItem(LOCAL_STORAGE_KEYS.language)).toBe('ja');
	expect(reload).toHaveBeenCalledOnce();
	expect(onSave).toHaveBeenCalledExactlyOnceWith(true);
});
