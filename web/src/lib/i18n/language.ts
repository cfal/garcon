import {
	baseLocale,
	isLocale,
	locales,
	overwriteGetLocale,
	type Locale,
} from '$lib/paraglide/runtime.js';
import { setFormatLocale } from '$lib/utils/format-locale';
import {
	LOCAL_STORAGE_KEYS,
	getLocalStorageItem,
	removeLocalStorageItem,
	setLocalStorageItem,
} from '$lib/utils/local-persistence';

export const AUTOMATIC_LANGUAGE = 'auto';
export type LanguagePreference = Locale | typeof AUTOMATIC_LANGUAGE;
export const LANGUAGE_PREFERENCES: readonly LanguagePreference[] = [AUTOMATIC_LANGUAGE, ...locales];

export const LANGUAGE_NAMES: Readonly<Record<Locale, string>> = {
	en: 'English',
	'zh-CN': '简体中文',
	'zh-TW': '繁體中文',
	ja: '日本語',
	vi: 'Tiếng Việt',
	es: 'Español',
};

let appliedPreference: LanguagePreference = AUTOMATIC_LANGUAGE;

function matchLanguage(tag: string): Locale | undefined {
	try {
		const { language, script } = new Intl.Locale(tag).maximize();
		if (language === 'zh') return script === 'Hant' ? 'zh-TW' : 'zh-CN';
		return locales.find((locale) => locale === language);
	} catch {
		return undefined;
	}
}

export function resolveLanguage(
	preference: LanguagePreference,
	browserLanguages: readonly string[],
): { locale: Locale; formatLocale: string | undefined } {
	const matches = browserLanguages.map((tag) => ({ tag, locale: matchLanguage(tag) }));
	const chosen =
		preference === AUTOMATIC_LANGUAGE ? matches.find(({ locale }) => locale)?.locale : preference;
	if (!chosen) return { locale: baseLocale, formatLocale: undefined };
	const regional = matches.find((match) => match.locale === chosen);
	return { locale: chosen, formatLocale: regional?.tag ?? chosen };
}

export function startLanguage(): void {
	appliedPreference = savedLanguage();
	const { locale, formatLocale } = resolveLanguage(appliedPreference, navigator.languages);
	overwriteGetLocale(() => locale);
	setFormatLocale(formatLocale);
	document.documentElement.lang = locale;
}

export function appliedLanguage(): LanguagePreference {
	return appliedPreference;
}

export function savedLanguage(): LanguagePreference {
	const saved = getLocalStorageItem(LOCAL_STORAGE_KEYS.language);
	return isLocale(saved) ? saved : AUTOMATIC_LANGUAGE;
}

export function saveLanguage(preference: LanguagePreference): boolean {
	if (preference === AUTOMATIC_LANGUAGE) removeLocalStorageItem(LOCAL_STORAGE_KEYS.language);
	else setLocalStorageItem(LOCAL_STORAGE_KEYS.language, preference);
	return savedLanguage() === preference;
}

export function changeLanguage(preference: string): boolean {
	const target = isLocale(preference) ? preference : AUTOMATIC_LANGUAGE;
	if (!saveLanguage(target)) return false;
	if (target !== appliedPreference) window.location.reload();
	return true;
}
