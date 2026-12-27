import { cleanup, render, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { flushSync } from 'svelte';
import { TYPOGRAPHY_SURFACES } from '../typography';
import ThemeControllerTestHost from './ThemeControllerTestHost.svelte';
import { THEME_PROFILES, type ThemePreference } from '../themes.js';

interface MatchMediaHarness {
	readonly listeners: Set<(event: MediaQueryListEvent) => void>;
	setDark(value: boolean): void;
}

function installMatchMedia(initialDark = false): MatchMediaHarness {
	let dark = initialDark;
	const listeners = new Set<(event: MediaQueryListEvent) => void>();
	vi.stubGlobal(
		'matchMedia',
		vi.fn(
			() =>
				({
					get matches() {
						return dark;
					},
					media: '(prefers-color-scheme: dark)',
					onchange: null,
					addEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
						listeners.add(listener);
					},
					removeEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
						listeners.delete(listener);
					},
					addListener: vi.fn(),
					removeListener: vi.fn(),
					dispatchEvent: vi.fn(),
				}) as unknown as MediaQueryList,
		),
	);
	return {
		listeners,
		setDark(value: boolean) {
			dark = value;
			for (const listener of listeners) listener({ matches: dark } as MediaQueryListEvent);
		},
	};
}

function renderController(initialPreference: ThemePreference) {
	const setTerminalPresentation = vi.fn();
	const setEditorPresentation = vi.fn();
	const reportError = vi.fn();
	const rendered = render(ThemeControllerTestHost, {
		initialPreference,
		setTerminalPresentation,
		setEditorPresentation,
		reportError,
	});
	return { ...rendered, setTerminalPresentation, setEditorPresentation, reportError };
}

describe('ThemeController', () => {
	beforeEach(() => {
		document.head.innerHTML =
			'<meta name="theme-color" content="#000000"><meta name="apple-mobile-web-app-status-bar-style" content="default">';
		document.documentElement.removeAttribute('data-theme');
		document.documentElement.removeAttribute('data-theme-appearance');
		document.documentElement.removeAttribute('data-interface-font');
		document.documentElement.removeAttribute('data-code-editor-font');
		document.documentElement.className = '';
		document.documentElement.style.cssText = `
			--terminal-bg: 0 0% 100%;
			--terminal-foreground: 0 0% 10%;
			--terminal-cursor: 0 0% 10%;
			--terminal-selection-bg: 0 0% 90%;
			--terminal-selection-foreground: 0 0% 10%;
		`;
	});

	afterEach(() => {
		cleanup();
		vi.unstubAllGlobals();
	});

	it('subscribes only in System mode and cleans the listener up', async () => {
		const media = installMatchMedia();
		const fixed = renderController({ mode: 'fixed', themeId: 'classic-light' });
		await waitFor(() => expect(fixed.setEditorPresentation).toHaveBeenCalledOnce());
		expect(media.listeners).toHaveLength(0);

		fixed.component.setPreference({
			mode: 'system',
			lightThemeId: 'classic-light',
			darkThemeId: 'classic-dark',
		});
		await waitFor(() => expect(media.listeners).toHaveLength(1));
		media.setDark(true);
		await waitFor(() => expect(document.documentElement.dataset.theme).toBe('classic-dark'));
		expect(
			document
				.querySelector('meta[name="apple-mobile-web-app-status-bar-style"]')
				?.getAttribute('content'),
		).toBe('default');

		media.setDark(false);
		await waitFor(() => expect(document.documentElement.dataset.theme).toBe('classic-light'));
		expect(
			document
				.querySelector('meta[name="apple-mobile-web-app-status-bar-style"]')
				?.getAttribute('content'),
		).toBe('default');

		fixed.component.setPreference({ mode: 'fixed', themeId: 'phosphor-light' });
		await waitFor(() => expect(media.listeners).toHaveLength(0));
	});

	it.each(THEME_PROFILES)('preserves the static iOS status bar for $id', async (profile) => {
		installMatchMedia();
		renderController({ mode: 'fixed', themeId: profile.id });
		await waitFor(() => expect(document.documentElement.dataset.theme).toBe(profile.id));
		expect(document.documentElement.dataset.themeAppearance).toBe('standard');

		expect(
			document
				.querySelector('meta[name="apple-mobile-web-app-status-bar-style"]')
				?.getAttribute('content'),
		).toBe('default');
	});

	it('changes appearance without changing palette or resetting renderer presentation', async () => {
		const media = installMatchMedia();
		const rendered = renderController({
			mode: 'system',
			lightThemeId: 'rose-light',
			darkThemeId: 'moss-dark',
		});
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());
		rendered.component.setTerminalAppearance(true);
		await waitFor(() => expect(document.documentElement.dataset.themeAppearance).toBe('terminal'));
		expect(document.documentElement.dataset.theme).toBe('rose-light');
		expect(rendered.setEditorPresentation).toHaveBeenCalledOnce();
		expect(rendered.setTerminalPresentation).toHaveBeenCalledOnce();
		media.setDark(true);
		await waitFor(() => expect(document.documentElement.dataset.theme).toBe('moss-dark'));
		expect(document.documentElement.dataset.themeAppearance).toBe('terminal');
		rendered.component.setTerminalAppearance(false);
		await waitFor(() => expect(document.documentElement.dataset.themeAppearance).toBe('standard'));
		expect(document.documentElement.dataset.theme).toBe('moss-dark');
	});

	it('projects root state and metadata before resolving the terminal background', async () => {
		installMatchMedia();
		const computedStyle = vi.spyOn(globalThis, 'getComputedStyle').mockImplementation(() => {
			expect(document.documentElement.dataset.theme).toBe('phosphor-dark');
			expect(document.documentElement.classList.contains('dark')).toBe(true);
			expect(document.documentElement.style.colorScheme).toBe('dark');
			expect(document.querySelector('meta[name="theme-color"]')?.getAttribute('content')).toBe(
				'#090b11',
			);
			return { getPropertyValue: () => '222 35% 4%' } as unknown as CSSStyleDeclaration;
		});
		const rendered = renderController({ mode: 'fixed', themeId: 'phosphor-dark' });

		await waitFor(() => expect(rendered.setTerminalPresentation).toHaveBeenCalledOnce());
		expect(rendered.setTerminalPresentation).toHaveBeenCalledWith({
			colorScheme: 'dark',
			rendererPalette: 'standard',
			background: 'rgb(7, 9, 14)',
			foreground: 'rgb(7, 9, 14)',
			cursor: 'rgb(7, 9, 14)',
			selectionBackground: 'rgb(7, 9, 14)',
			selectionForeground: 'rgb(7, 9, 14)',
		});
		expect(rendered.setEditorPresentation).toHaveBeenCalledWith({
			colorScheme: 'dark',
			rendererPalette: 'standard',
		});
		computedStyle.mockRestore();
	});

	it('projects independent fonts without changing appearance or renderer palettes', async () => {
		installMatchMedia();
		const rendered = renderController({ mode: 'fixed', themeId: 'ansi-light' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());
		expect(document.documentElement.dataset.interfaceFont).toBe('default');
		expect(document.documentElement.dataset.codeEditorFont).toBe('default');
		for (const [interfaceFont, codeEditorFont] of [
			['departure-mono', 'default'],
			['default', 'departure-mono'],
			['departure-mono', 'departure-mono'],
		] as const) {
			rendered.component.setTypography({ interfaceFont, codeEditorFont });
			await waitFor(() =>
				expect(document.documentElement.dataset.interfaceFont).toBe(interfaceFont),
			);
			expect(document.documentElement.dataset.codeEditorFont).toBe(codeEditorFont);
			expect(document.documentElement.dataset.themeAppearance).toBe('standard');
			expect(document.documentElement.dataset.theme).toBe('ansi-light');
			expect(rendered.setEditorPresentation).toHaveBeenCalledOnce();
			expect(rendered.setTerminalPresentation).toHaveBeenCalledOnce();
		}
	});

	it('keeps the current palette until the desired stylesheet loads and ignores stale completions', async () => {
		installMatchMedia();
		const manifest = document.createElement('script');
		manifest.id = 'garcon-theme-stylesheets';
		manifest.type = 'application/json';
		manifest.textContent = JSON.stringify({
			'rose-dark': '/nested/_app/rose-dark.css',
			'neko-light': '/nested/_app/neko-light.css',
		});
		document.head.append(manifest);
		const insert = vi.spyOn(manifest, 'after').mockImplementation(() => {});
		onTestFinished(() => insert.mockRestore());
		function lastStylesheet() {
			const link = insert.mock.lastCall?.[0];
			if (!(link instanceof HTMLLinkElement)) throw new Error('Expected a stylesheet link');
			return link;
		}
		const rendered = renderController({ mode: 'fixed', themeId: 'phosphor-light' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());
		flushSync(() => rendered.component.setPreference({ mode: 'fixed', themeId: 'rose-dark' }));
		const rose = lastStylesheet();
		expect(rose.rel).toBe('stylesheet');
		expect(rose.getAttribute('href')).toBe('/nested/_app/rose-dark.css');
		flushSync(() => rendered.component.setPreference({ mode: 'fixed', themeId: 'neko-light' }));
		expect(document.documentElement.dataset.theme).toBe('phosphor-light');
		rose.dispatchEvent(new Event('load'));
		await Promise.resolve();
		expect(document.documentElement.dataset.theme).toBe('phosphor-light');

		const neko = lastStylesheet();
		expect(neko.dataset.garconTheme).toBe('neko-light');
		neko.dispatchEvent(new Event('error'));
		await waitFor(() => expect(rendered.reportError).toHaveBeenCalledOnce());
		expect(document.documentElement.dataset.theme).toBe('phosphor-light');
		flushSync(() => window.dispatchEvent(new Event('online')));
		const retry = lastStylesheet();
		expect(retry).not.toBe(neko);
		retry.dispatchEvent(new Event('load'));
		await waitFor(() => expect(document.documentElement.dataset.theme).toBe('neko-light'));
		expect(rendered.setEditorPresentation).toHaveBeenCalledTimes(2);
	});

	it('projects only the changed font and clears its override on reset', async () => {
		installMatchMedia();
		const rendered = renderController({ mode: 'fixed', themeId: 'ansi-light' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());
		const observer = new MutationObserver(() => {});
		observer.observe(document.documentElement, { attributes: true });
		try {
			flushSync(() => rendered.component.setTypography({ interfaceFont: 'departure-mono' }));
			expect(observer.takeRecords().map((record) => record.attributeName)).toEqual([
				'style',
				'data-interface-font',
			]);
			flushSync(() => rendered.component.setTypography({ codeEditorFont: 'departure-mono' }));
			expect(observer.takeRecords().map((record) => record.attributeName)).toEqual([
				'style',
				'data-code-editor-font',
			]);
			expect(document.documentElement.style.getPropertyValue('--code-editor-font-override')).toBe(
				'"Departure Mono", var(--system-code-font)',
			);
			flushSync(() => rendered.component.setTypography({ codeEditorFont: 'default' }));
			expect(document.documentElement.style.getPropertyValue('--code-editor-font-override')).toBe(
				'',
			);
			expect(document.documentElement.style.getPropertyValue('--interface-font-override')).toBe(
				'var(--font-choice-departure-mono)',
			);
		} finally {
			observer.disconnect();
		}
	});

	it.each(TYPOGRAPHY_SURFACES)(
		'projects and clears $id size without touching other surfaces',
		async ({ id, sizeKey, defaultSize }) => {
			installMatchMedia();
			const rendered = renderController({ mode: 'fixed', themeId: 'ansi-light' });
			await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());
			flushSync(() => rendered.component.setTypography({ [sizeKey]: '20' }));
			const root = document.documentElement;
			expect(root.getAttribute(`data-${id}-font-size`)).toBe('20');
			expect(root.style.getPropertyValue(`--${id}-font-size`)).toBe('20px');
			expect(root.style.getPropertyValue(`--${id}-font-scale`)).toBe(String(20 / defaultSize));
			for (const other of TYPOGRAPHY_SURFACES) {
				if (other.id !== id)
					expect(root.getAttribute(`data-${other.id}-font-size`)).toBe('default');
			}
			flushSync(() => rendered.component.setTypography({ [sizeKey]: 'default' }));
			expect(root.style.getPropertyValue(`--${id}-font-size`)).toBe('');
			expect(root.style.getPropertyValue(`--${id}-font-scale`)).toBe('1');
			expect(rendered.setEditorPresentation).toHaveBeenCalledOnce();
		},
	);

	it.each([
		'--terminal-bg',
		'--terminal-foreground',
		'--terminal-cursor',
		'--terminal-selection-bg',
		'--terminal-selection-foreground',
	])('reports an invalid %s once while continuing editor updates', async (invalidToken) => {
		installMatchMedia();
		vi.spyOn(globalThis, 'getComputedStyle').mockReturnValue({
			getPropertyValue: (property: string) => (property === invalidToken ? 'invalid' : '0 0% 100%'),
		} as unknown as CSSStyleDeclaration);
		const rendered = renderController({ mode: 'fixed', themeId: 'classic-light' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());

		expect(rendered.setTerminalPresentation).not.toHaveBeenCalled();
		expect(rendered.reportError).toHaveBeenCalledOnce();
		rendered.component.setPreference({ mode: 'fixed', themeId: 'classic-dark' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledTimes(2));
		rendered.component.setPreference({ mode: 'fixed', themeId: 'classic-light' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledTimes(3));
		expect(rendered.reportError).toHaveBeenCalledTimes(2);
	});

	it('skips terminal projection when the browser does not resolve theme styles', async () => {
		installMatchMedia();
		vi.spyOn(globalThis, 'getComputedStyle').mockReturnValue({
			getPropertyValue: () => '',
		} as unknown as CSSStyleDeclaration);
		const rendered = renderController({ mode: 'fixed', themeId: 'phosphor-light' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());

		expect(rendered.setTerminalPresentation).not.toHaveBeenCalled();
		expect(rendered.reportError).not.toHaveBeenCalled();
	});

	it('projects UI zoom and display density attributes and scale token onto root', async () => {
		installMatchMedia();
		const rendered = renderController({ mode: 'fixed', themeId: 'phosphor-light' });
		await waitFor(() => expect(rendered.setEditorPresentation).toHaveBeenCalledOnce());
		const root = document.documentElement;
		expect(root.getAttribute('data-ui-zoom')).toBe('100');
		expect(root.style.getPropertyValue('--ui-scale')).toBe('1');
		expect(root.getAttribute('data-display-density')).toBe('default');

		flushSync(() => {
			rendered.component.setUiZoom('85');
			rendered.component.setDisplayDensity('compact');
		});
		expect(root.getAttribute('data-ui-zoom')).toBe('85');
		expect(root.style.getPropertyValue('--ui-scale')).toBe('0.85');
		expect(root.getAttribute('data-display-density')).toBe('compact');

		flushSync(() => {
			rendered.component.setUiZoom('125');
			rendered.component.setDisplayDensity('comfortable');
		});
		expect(root.getAttribute('data-ui-zoom')).toBe('125');
		expect(root.style.getPropertyValue('--ui-scale')).toBe('1.25');
		expect(root.getAttribute('data-display-density')).toBe('comfortable');
	});
});
