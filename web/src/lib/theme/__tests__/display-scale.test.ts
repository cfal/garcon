import { afterEach, describe, expect, it } from 'vitest';
import {
	DEFAULT_DISPLAY_DENSITY,
	DEFAULT_UI_ZOOM,
	DISPLAY_DENSITY_OPTIONS,
	UI_ZOOM_OPTIONS,
	displayDensityScale,
	observeDisplayMetrics,
	observeDisplayScale,
	observeUiZoomScale,
	parseDisplayDensityPreference,
	parseUiZoomPreference,
	readDisplayDensityScale,
	readDisplayScale,
	readUiZoomScale,
	uiZoomScale,
} from '../display-scale.js';

describe('display scale preferences', () => {
	afterEach(() => {
		document.documentElement.removeAttribute('data-ui-zoom');
		document.documentElement.removeAttribute('data-display-density');
	});

	it('validates zoom options and maps percentages to multipliers', () => {
		for (const option of UI_ZOOM_OPTIONS) {
			expect(parseUiZoomPreference(option)).toBe(option);
			expect(uiZoomScale(option)).toBe(Number(option) / 100);
		}
		for (const invalid of ['50', '100%', 100, null, undefined, 'invalid']) {
			expect(parseUiZoomPreference(invalid)).toBe(DEFAULT_UI_ZOOM);
		}
		expect(uiZoomScale(undefined)).toBe(1);
	});

	it('validates density options and maps presets to spacing multipliers', () => {
		for (const option of DISPLAY_DENSITY_OPTIONS) {
			expect(parseDisplayDensityPreference(option)).toBe(option);
		}
		expect(displayDensityScale('compact')).toBe(0.85);
		expect(displayDensityScale('default')).toBe(1);
		expect(displayDensityScale('comfortable')).toBe(1.15);
		for (const invalid of ['dense', 'spacious', 1, null, undefined]) {
			expect(parseDisplayDensityPreference(invalid)).toBe(DEFAULT_DISPLAY_DENSITY);
		}
		expect(displayDensityScale(undefined)).toBe(1);
	});

	it('reads and observes zoom, density, and combined scale from root attributes', async () => {
		expect(readUiZoomScale(document)).toBe(1);
		expect(readDisplayDensityScale(document)).toBe(1);
		expect(readDisplayScale(document)).toBe(1);
		const observed: number[] = [];
		const observedZoom: number[] = [];
		const observedMetrics: Array<{ uiScale: number; densityScale: number }> = [];
		const stop = observeDisplayScale(document, (scale) => observed.push(scale));
		const stopZoom = observeUiZoomScale(document, (scale) => observedZoom.push(scale));
		const stopMetrics = observeDisplayMetrics(document, (metrics) => observedMetrics.push(metrics));
		try {
			expect(observed).toEqual([1]);
			expect(observedZoom).toEqual([1]);
			expect(observedMetrics).toEqual([{ uiScale: 1, densityScale: 1 }]);
			document.documentElement.setAttribute('data-ui-zoom', '80');
			await Promise.resolve();
			expect(observed.at(-1)).toBeCloseTo(0.8);
			expect(observedZoom.at(-1)).toBeCloseTo(0.8);
			expect(observedMetrics.at(-1)).toEqual({ uiScale: 0.8, densityScale: 1 });
			document.documentElement.setAttribute('data-display-density', 'compact');
			await Promise.resolve();
			expect(observed.at(-1)).toBeCloseTo(0.8 * 0.85);
			expect(observedZoom.at(-1)).toBeCloseTo(0.8);
			expect(observedMetrics.at(-1)).toEqual({ uiScale: 0.8, densityScale: 0.85 });
		} finally {
			stop();
			stopZoom();
			stopMetrics();
		}
	});
});
