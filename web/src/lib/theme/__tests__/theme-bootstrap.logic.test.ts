import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import { describe, expect, it } from 'vitest';
import { FONT_OPTIONS } from '../fonts.js';
import {
	DISPLAY_DENSITY_OPTIONS,
	UI_ZOOM_OPTIONS,
	parseDisplayDensityPreference,
	parseUiZoomPreference,
	uiZoomScale,
} from '../display-scale.js';
import {
	THEME_PROFILES,
	getThemeProfile,
	parseThemePreference,
	resolveThemeId,
} from '../themes.js';
import {
	TYPOGRAPHY_SIZE_OPTIONS,
	TYPOGRAPHY_SURFACES,
	parseFontSizePreference,
	parseSurfaceFont,
	typographyFontOverride,
	typographyScale,
} from '../typography.js';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';

const html = readFileSync(new URL('../../../app.html', import.meta.url), 'utf8');
const script = html.match(/<script>\s*([\s\S]*?)<\/script>/)?.[1];
if (!script) throw new Error('Inline theme bootstrap missing');

function bootstrap(stored: Record<string, unknown>, dark = false, stylesheets = {}, host?: object) {
	const attributes = new Map<string, string>();
	const properties = new Map<string, string>();
	const root = {
		dataset: { theme: '', themeAppearance: '', nativeIos: undefined as string | undefined },
		style: {
			colorScheme: '',
			setProperty: (name: string, value: string) => properties.set(name, value),
		},
		classList: { toggle: (name: string, flag: boolean) => attributes.set(name, String(flag)) },
		setAttribute: (name: string, value: string) => attributes.set(name, value),
	};
	const writes: string[] = [];
	let viewport = 'width=device-width, viewport-fit=auto';
	runInNewContext(script!, {
		...(host ? { window: { __GARCON_NATIVE__: host } } : {}),
		matchMedia: () => ({ matches: dark }),
		localStorage: {
			getItem: (key: string) =>
				key === LOCAL_STORAGE_KEYS.localSettings ? JSON.stringify(stored) : null,
		},
		document: {
			documentElement: root,
			getElementById: () => ({ textContent: JSON.stringify(stylesheets) }),
			querySelector: (selector: string) => selector.includes('viewport')
				? { getAttribute: () => viewport, setAttribute: (_: string, value: string) => { viewport = value; } }
				: { setAttribute: root.setAttribute },
			write: (tag: string) => writes.push(tag),
		},
	});
	return { root, attributes, properties, writes, viewport };
}

it('uses edge-to-edge geometry only for the iOS host', () => {
	const colors: string[] = [];
	const host = {
		version: 1,
		appearance: {
			setBackgroundColor: (hex: string) => colors.push(hex),
		},
	};
	for (const browser of [undefined, {}, { ...host, version: 2, keyboard: {} }]) {
		const result = bootstrap({}, false, {}, browser);
		expect(result.viewport).toContain('viewport-fit=auto');
		expect(result.root.dataset.nativeIos).toBeUndefined();
	}
	expect(colors).toEqual([]);
	const android = bootstrap({}, false, {}, host);
	expect(android.viewport).toBe('width=device-width, viewport-fit=auto');
	expect(android.root.dataset.nativeIos).toBeUndefined();
	expect(colors).toEqual([android.attributes.get('content')]);
	colors.length = 0;
	const result = bootstrap({}, false, {}, { ...host, keyboard: {} });
	expect(result.root.dataset.nativeIos).toBe('true');
	expect(result.viewport).toBe('width=device-width, viewport-fit=cover');
	expect(colors).toEqual([result.attributes.get('content')]);
});

describe('inline theme metadata matches the live theme contracts', () => {
	it.each(THEME_PROFILES)('projects the browser palette for $id', (profile) => {
		const colors: string[] = [];
		const host = {
			version: 1,
			appearance: {
				setBackgroundColor: (hex: string) => colors.push(hex),
			},
		};
		const { root, attributes } = bootstrap(
			{ themePreference: { mode: 'fixed', themeId: profile.id } },
			false,
			{},
			host,
		);
		expect(root.dataset.theme).toBe(profile.id);
		expect(root.style.colorScheme).toBe(profile.colorScheme);
		expect(attributes.get('content')).toBe(profile.browserThemeColor);
		expect(colors).toEqual([profile.browserThemeColor]);
		if (profile.id === 'classic-dark' || profile.id === 'colorblind-dark') {
			expect(profile.browserThemeColor).toBe('#1a1a1a');
		}
	});

	it.each([false, true])(
		'uses the canonical fallback for malformed settings (dark: %s)',
		(dark) => {
			const themePreference = {
				mode: 'system',
				lightThemeId: 'classic-dark',
				darkThemeId: 'unknown',
			};
			const fallback = getThemeProfile(
				resolveThemeId(parseThemePreference(themePreference), dark ? 'dark' : 'light'),
			);
			expect(bootstrap({ themePreference }, dark).root.dataset.theme).toBe(fallback.id);
		},
	);

	it.each(FONT_OPTIONS)('keeps surface-specific validation and styles for %s', (font) => {
		for (const size of [...TYPOGRAPHY_SIZE_OPTIONS, 'invalid']) {
			const preferences = Object.fromEntries(
				TYPOGRAPHY_SURFACES.flatMap(({ fontKey, sizeKey }) => [
					[fontKey, font],
					[sizeKey, size],
				]),
			);
			const { attributes, properties } = bootstrap(preferences);
			for (const { id, fontKey, sizeKey } of TYPOGRAPHY_SURFACES) {
				const font = parseSurfaceFont(id, preferences[fontKey]);
				const size = parseFontSizePreference(preferences[sizeKey]);
				expect(attributes.get(`data-${id}-font`)).toBe(font);
				expect(attributes.get(`data-${id}-font-size`)).toBe(size);
				expect(properties.get(`--${id}-font-override`) ?? '').toBe(
					typographyFontOverride(id, font),
				);
				expect(properties.get(`--${id}-font-scale`)).toBe(String(typographyScale(id, size)));
			}
		}
	});

	it('projects UI zoom and display density before hydration with canonical fallbacks', () => {
		for (const uiZoom of [...UI_ZOOM_OPTIONS, 'invalid', 80]) {
			for (const displayDensity of [...DISPLAY_DENSITY_OPTIONS, 'dense', null]) {
				const { attributes, properties } = bootstrap({ uiZoom, displayDensity });
				const expectedZoom = parseUiZoomPreference(uiZoom);
				const expectedDensity = parseDisplayDensityPreference(displayDensity);
				expect(attributes.get('data-ui-zoom')).toBe(expectedZoom);
				expect(properties.get('--ui-scale')).toBe(String(uiZoomScale(expectedZoom)));
				expect(attributes.get('data-display-density')).toBe(expectedDensity);
			}
		}
	});

	it('inserts only the selected stylesheet before the application bootstrap', () => {
		const stylesheets = {
			'rose-dark': '/nested/_app/rose.css',
			'moss-light': '/nested/_app/moss.css',
		};
		const { writes } = bootstrap(
			{ themePreference: { mode: 'fixed', themeId: 'rose-dark' } },
			false,
			stylesheets,
		);
		expect(writes).toEqual([
			'<link rel="stylesheet" data-garcon-theme="rose-dark" href="/nested/_app/rose.css">',
		]);
		expect(bootstrap({}, false, stylesheets).writes).toEqual([]);
	});
});
