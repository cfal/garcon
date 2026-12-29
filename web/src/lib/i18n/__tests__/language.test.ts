import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as m from '$lib/paraglide/messages.js';
import { getLocale, overwriteGetLocale } from '$lib/paraglide/runtime.js';
import { formatLocale, setFormatLocale } from '$lib/utils/format-locale';
import { BROWSER_LOGOUT_CLEANUP_KEY } from '$lib/utils/browser-data-lifetime';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import {
	appliedLanguage,
	changeLanguage,
	resolveLanguage,
	savedLanguage,
	startLanguage,
} from '../language';

describe('resolveLanguage', () => {
	it.each([
		['zh-TW', 'zh-TW'],
		['zh-HK', 'zh-TW'],
		['zh-MO', 'zh-TW'],
		['zh-Hant', 'zh-TW'],
		['zh-Hant-CN', 'zh-TW'],
		['zh', 'zh-CN'],
		['zh-CN', 'zh-CN'],
		['zh-SG', 'zh-CN'],
		['zh-Hans-HK', 'zh-CN'],
		['ja-JP', 'ja'],
		['vi-VN', 'vi'],
		['es-419', 'es'],
		['es-MX', 'es'],
		['en-GB', 'en'],
	])('maps the browser language %s to %s', (tag, locale) => {
		expect(resolveLanguage(null, [tag])).toEqual({ locale, formatLocale: tag });
	});

	it('uses the first supported browser language', () => {
		expect(resolveLanguage(null, ['fr-FR', 'ja-JP', 'en-US'])).toEqual({
			locale: 'ja',
			formatLocale: 'ja-JP',
		});
	});

	it.each([[[]], [['fr-FR']], [['c']], [['']]])(
		'falls back to English and leaves regional formats to the browser for %j',
		(languages) => {
			expect(resolveLanguage(null, languages)).toEqual({ locale: 'en', formatLocale: undefined });
		},
	);

	it('prefers a saved language and keeps its matching browser region', () => {
		expect(resolveLanguage('es', ['en-GB', 'es-AR'])).toEqual({
			locale: 'es',
			formatLocale: 'es-AR',
		});
		expect(resolveLanguage('ja', ['en-GB'])).toEqual({ locale: 'ja', formatLocale: 'ja' });
	});

	it('ignores an unknown saved language', () => {
		expect(resolveLanguage('xx', ['vi']).locale).toBe('vi');
	});
});

describe('language preference', () => {
	const reload = vi.fn();

	beforeEach(() => {
		localStorage.clear();
		startLanguage();
		reload.mockReset();
		vi.spyOn(window.location, 'reload').mockImplementation(reload);
	});

	afterEach(() => {
		vi.restoreAllMocks();
		localStorage.clear();
		overwriteGetLocale(() => 'en');
		setFormatLocale(undefined);
		document.documentElement.removeAttribute('lang');
	});

	it('applies the language to messages, formats and the document', () => {
		vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['zh-HK', 'en-US']);
		startLanguage();
		expect(getLocale()).toBe('zh-TW');
		expect(formatLocale()).toBe('zh-HK');
		expect(document.documentElement.lang).toBe('zh-TW');
		expect(m.settings_language()).toBe(m.settings_language({}, { locale: 'zh-TW' }));
	});

	it('records the preference applied at startup', () => {
		vi.spyOn(navigator, 'languages', 'get').mockReturnValue(['ja-JP']);
		startLanguage();
		expect(appliedLanguage()).toBe('auto');
		localStorage.setItem(LOCAL_STORAGE_KEYS.language, 'es');
		expect(appliedLanguage()).toBe('auto');
		startLanguage();
		expect(appliedLanguage()).toBe('es');
	});

	it('saves a choice, reloads once and leaves first-run settings untouched', () => {
		expect(changeLanguage('vi')).toBe(true);
		expect(savedLanguage()).toBe('vi');
		expect(reload).toHaveBeenCalledOnce();
		expect(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)).toBeNull();
	});

	it('returns to the browser language when Automatic is chosen', () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.language, 'vi');
		startLanguage();
		expect(changeLanguage('auto')).toBe(true);
		expect(savedLanguage()).toBe('auto');
		expect(localStorage.getItem(LOCAL_STORAGE_KEYS.language)).toBeNull();
		expect(reload).toHaveBeenCalledOnce();
	});

	it('does not reload when the saved preference matches the applied language', () => {
		expect(changeLanguage('vi')).toBe(true);
		expect(reload).toHaveBeenCalledOnce();
		expect(changeLanguage('auto')).toBe(true);
		expect(savedLanguage()).toBe('auto');
		expect(reload).toHaveBeenCalledOnce();
	});

	it('does not reload when saving the choice fails', () => {
		localStorage.setItem(
			BROWSER_LOGOUT_CLEANUP_KEY,
			JSON.stringify({ epoch: 'blocked', deadline: Date.now() + 5_000 }),
		);
		expect(changeLanguage('vi')).toBe(false);
		expect(savedLanguage()).toBe('auto');
		expect(reload).not.toHaveBeenCalled();
	});

	it('does not reload when removing the choice fails', () => {
		localStorage.setItem(LOCAL_STORAGE_KEYS.language, 'vi');
		startLanguage();
		localStorage.setItem(
			BROWSER_LOGOUT_CLEANUP_KEY,
			JSON.stringify({ epoch: 'blocked', deadline: Date.now() + 5_000 }),
		);
		expect(changeLanguage('auto')).toBe(false);
		expect(savedLanguage()).toBe('vi');
		expect(reload).not.toHaveBeenCalled();
	});
});
