import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FONT_OPTIONS } from '../fonts';
import {
	createLocalSettingsStore,
	type LocalSettingsStore,
} from '$lib/stores/local-settings.svelte';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence';
import {
	TYPOGRAPHY_DEFAULTS,
	TYPOGRAPHY_SURFACES,
	TYPOGRAPHY_SIZE_OPTIONS,
	parseSurfaceFont,
	typographyFontOverride,
	typographyScale,
	readTypographyScale,
} from '../typography';

describe('scoped typography preferences', () => {
	it('preserves existing Departure fallback families by owner', () => {
		for (const surface of ['chat-list', 'chat-feed', 'chat-output'] as const)
			expect(typographyFontOverride(surface, 'departure-mono')).toBe(
				'"Departure Mono", var(--system-ui-font)',
			);
		for (const surface of ['chat-code', 'code-editor', 'expanded-editor', 'code-diff'] as const)
			expect(typographyFontOverride(surface, 'departure-mono')).toBe(
				'"Departure Mono", var(--system-code-font)',
			);
		expect(typographyFontOverride('interface', 'departure-mono')).toBe(
			'var(--font-choice-departure-mono)',
		);
	});
	const stores: LocalSettingsStore[] = [];
	function parseStoredTypography(values: Record<string, unknown>) {
		localStorage.setItem(LOCAL_STORAGE_KEYS.localSettings, JSON.stringify(values));
		return createStore().snapshot();
	}
	function createStore() {
		const store = createLocalSettingsStore();
		stores.push(store);
		return store;
	}
	beforeEach(() => localStorage.clear());
	afterEach(() => {
		for (const store of stores.splice(0)) store.destroy();
	});

	it('keeps all surfaces at their renderer defaults', () => {
		expect(createStore().snapshot()).toMatchObject(TYPOGRAPHY_DEFAULTS);
	});

	it.each(TYPOGRAPHY_SURFACES)(
		'uses the $id scale for preferences and DOM reads',
		({ id, defaultSize }) => {
			const attribute = `data-${id}-font-size`;
			try {
				for (const size of TYPOGRAPHY_SIZE_OPTIONS) {
					const expected = size === 'default' ? 1 : Number(size) / defaultSize;
					expect(typographyScale(id, size)).toBe(expected);
					document.documentElement.setAttribute(attribute, size);
					expect(readTypographyScale(document, id)).toBe(expected);
				}
				document.documentElement.setAttribute(attribute, 'invalid');
				expect(readTypographyScale(document, id)).toBe(1);
				document.documentElement.removeAttribute(attribute);
				expect(readTypographyScale(document, id)).toBe(1);
			} finally {
				document.documentElement.removeAttribute(attribute);
			}
		},
	);

	it.each([undefined, null, 'default'])(
		'keeps numeric sizes literal regardless of Interface size %s',
		(interfaceFontSize) => {
			const sizes = { codeEditorFontSize: '12', gitDiffFontSize: '12', terminalFontSize: '13' };
			const preferences = Object.freeze(
				interfaceFontSize === undefined ? sizes : { ...sizes, interfaceFontSize },
			);
			expect(parseStoredTypography(preferences)).toMatchObject({ ...TYPOGRAPHY_DEFAULTS, ...sizes });
		},
	);

	it.each([undefined, 'default', null, 'bad'])(
		'keeps missing or defaulted owners independent (%s)',
		(value) => {
			expect(
				parseStoredTypography({
					codeEditorFont: 'jetbrains-mono',
					codeEditorFontSize: '20',
					chatCodeFont: 'departure-mono',
					chatCodeFontSize: '18',
					...(value === undefined
						? {}
						: {
								expandedEditorFont: value,
								expandedEditorFontSize: value,
								chatOutputFont: value,
								chatOutputFontSize: value,
							}),
				}),
			).toMatchObject({
				expandedEditorFont: 'default',
				expandedEditorFontSize: 'default',
				chatOutputFont: 'default',
				chatOutputFontSize: 'default',
			});
		},
	);

	it.each(TYPOGRAPHY_SURFACES)('enforces font eligibility for $id', ({ id, fontKey }) => {
		const monospaceOnly = ['chat-code', 'code-editor', 'code-diff', 'terminal'].includes(id);
		const monospaceChoices = new Set([
			'default',
			'system-mono',
			'departure-mono',
			'jetbrains-mono',
			'ibm-plex-mono',
			'source-code-pro',
		]);
		for (const font of FONT_OPTIONS) {
			const eligible = !monospaceOnly || monospaceChoices.has(font);
			const expected = eligible ? font : 'default';
			expect(parseSurfaceFont(id, font)).toBe(expected);
			expect(parseStoredTypography({ [fontKey]: font })[fontKey]).toBe(expected);
		}
	});

	it('applies a font and size together in one storage write without changing another owner', () => {
		const store = createStore();
		const persist = vi.spyOn(localStorage, 'setItem');
		try {
			store.setTypography('expanded-editor', 'inter', '18');
			expect(persist).toHaveBeenCalledTimes(1);
			expect(JSON.parse(localStorage.getItem(LOCAL_STORAGE_KEYS.localSettings)!)).toMatchObject({
				expandedEditorFont: 'inter',
				expandedEditorFontSize: '18',
				codeEditorFont: 'default',
				codeEditorFontSize: 'default',
			});
		} finally {
			persist.mockRestore();
		}
	});

	it.each(TYPOGRAPHY_SURFACES)('validates $id independently', ({ fontKey, sizeKey }) => {
		for (const invalid of [null, true, 14, '-1', '100', 'serif', {}, []]) {
			expect(parseStoredTypography({ [fontKey]: invalid, [sizeKey]: invalid })).toMatchObject(
				TYPOGRAPHY_DEFAULTS,
			);
		}
		for (const size of TYPOGRAPHY_SIZE_OPTIONS) {
			expect(
				parseStoredTypography({
					...TYPOGRAPHY_DEFAULTS,
					interfaceFontSize: 'default',
					[fontKey]: 'departure-mono',
					[sizeKey]: size,
				}),
			).toMatchObject({
				...TYPOGRAPHY_DEFAULTS,
				[fontKey]: 'departure-mono',
				[sizeKey]: size,
			});
		}
	});

	it.each(TYPOGRAPHY_SURFACES)(
		'persists and synchronizes $id without changing other surfaces',
		({ fontKey, sizeKey }) => {
			const store = createStore();
			store.set(fontKey, 'departure-mono');
			store.set(sizeKey, '18');
			const restored = createStore();
			expect(restored.snapshot()).toMatchObject({
				...TYPOGRAPHY_DEFAULTS,
				[fontKey]: 'departure-mono',
				[sizeKey]: '18',
			});
			store.set(sizeKey, 'default');
			window.dispatchEvent(
				new StorageEvent('storage', {
					key: LOCAL_STORAGE_KEYS.localSettings,
					storageArea: localStorage,
				}),
			);
			expect(restored[sizeKey]).toBe('default');
			expect(restored[fontKey]).toBe('departure-mono');
			localStorage.clear();
			window.dispatchEvent(new StorageEvent('storage', { key: null, storageArea: localStorage }));
			expect(restored.snapshot()).toMatchObject(TYPOGRAPHY_DEFAULTS);
		},
	);
});
