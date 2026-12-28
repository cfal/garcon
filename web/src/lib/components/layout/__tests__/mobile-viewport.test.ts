import { describe, expect, it } from 'vitest';
import {
	computeEffectiveViewportWidth,
	computeMobileViewportMetrics,
	computeMobileViewportWidthMetrics,
} from '../mobile-viewport';

describe('computeMobileViewportMetrics', () => {
	it('reports a docked keyboard without resizing a physically reduced viewport', () => {
		expect(computeMobileViewportMetrics({
			visualViewportHeight: 480, windowInnerHeight: 480, visualViewportOffsetTop: 0,
			nativeSoftwareKeyboardHeight: 320,
		})).toMatchObject({ keyboardVisible: true, keyboardHeight: 320, viewportOccluded: false });
	});

	it('uses visual viewport height without subtracting offsetTop', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 500,
			visualViewportOffsetTop: 120,
			windowInnerHeight: 800,
		});

		expect(metrics.appHeight).toBe(500);
		expect(metrics.viewportOffsetTop).toBe(120);
		expect(metrics.viewportCenterY).toBe(370);
		expect(metrics.keyboardHeight).toBe(300);
		expect(metrics.keyboardVisible).toBe(true);
		expect(metrics.viewportOccluded).toBe(true);
	});

	it('falls back to the previous app height for transient tiny viewport heights', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 1,
			visualViewportOffsetTop: 0,
			windowInnerHeight: 800,
			previousAppHeight: 720,
		});

		expect(metrics.appHeight).toBe(720);
		expect(metrics.keyboardVisible).toBe(true);
	});

	it('treats matching window and visual viewport shrinkage as a layout resize without keyboard occlusion', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 500,
			visualViewportOffsetTop: 0,
			windowInnerHeight: 500,
		});

		expect(metrics.appHeight).toBe(500);
		expect(metrics.viewportOffsetTop).toBe(0);
		expect(metrics.keyboardHeight).toBe(0);
		expect(metrics.keyboardVisible).toBe(false);
	});

	it('reports the keyboard hidden when the viewport matches the window height', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 800,
			visualViewportOffsetTop: 0,
			windowInnerHeight: 800,
		});

		expect(metrics.appHeight).toBe(800);
		expect(metrics.viewportOffsetTop).toBe(0);
		expect(metrics.keyboardHeight).toBe(0);
		expect(metrics.keyboardVisible).toBe(false);
	});

	it('does not report a status-bar-sized discrepancy as keyboard height', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 756,
			visualViewportOffsetTop: 0,
			windowInnerHeight: 800,
		});

		expect(metrics.keyboardVisible).toBe(false);
		expect(metrics.keyboardHeight).toBe(0);
		expect(metrics.viewportOccluded).toBe(false);
	});

	it('keeps viewportOccluded false for focused status-bar discrepancies with zero offsetTop', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 756,
			visualViewportOffsetTop: 0,
			windowInnerHeight: 800,
			editableFocused: true,
		});

		expect(metrics.keyboardVisible).toBe(false);
		expect(metrics.keyboardHeight).toBe(0);
		expect(metrics.viewportOffsetTop).toBe(0);
		expect(metrics.viewportOccluded).toBe(false);
	});

	it('marks viewportOccluded for a focused accessory bar shift without tripping keyboardVisible', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 969,
			visualViewportOffsetTop: 55,
			windowInnerHeight: 1024,
			editableFocused: true,
		});

		expect(metrics.appHeight).toBe(969);
		expect(metrics.viewportOffsetTop).toBe(55);
		expect(metrics.viewportCenterY).toBe(540);
		expect(metrics.keyboardHeight).toBe(0);
		expect(metrics.keyboardVisible).toBe(false);
		expect(metrics.viewportOccluded).toBe(true);
	});

	it('does not mark viewportOccluded when zoomed or when offsetTop clamps to zero on focus', () => {
		expect(
			computeMobileViewportMetrics({
				visualViewportHeight: 618,
				visualViewportOffsetTop: 120,
				windowInnerHeight: 618,
				editableFocused: true,
			}).viewportOccluded,
		).toBe(false);

		expect(
			computeMobileViewportMetrics({
				visualViewportHeight: 600,
				visualViewportOffsetTop: 120,
				visualViewportScale: 1.5,
				windowInnerHeight: 900,
				editableFocused: true,
			}).viewportOccluded,
		).toBe(false);
	});

	it('clamps stale or rubber-band offsetTop to zero when visual viewport fills window height', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 618,
			visualViewportOffsetTop: 120,
			windowInnerHeight: 618,
		});

		expect(metrics.appHeight).toBe(618);
		expect(metrics.viewportOffsetTop).toBe(0);
		expect(metrics.viewportCenterY).toBe(309);
		expect(metrics.keyboardHeight).toBe(0);
		expect(metrics.keyboardVisible).toBe(false);
	});

	it('clamps excessive offsetTop to the remaining layout height during keyboard occlusion', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 400,
			visualViewportOffsetTop: 350,
			windowInnerHeight: 618,
		});

		expect(metrics.appHeight).toBe(400);
		expect(metrics.viewportOffsetTop).toBe(218);
		expect(metrics.viewportCenterY).toBe(418);
		expect(metrics.keyboardHeight).toBe(218);
		expect(metrics.keyboardVisible).toBe(true);
	});

	it('ignores stale offsetTop paired with a status-bar-sized height discrepancy', () => {
		const metrics = computeMobileViewportMetrics({
			visualViewportHeight: 756,
			visualViewportOffsetTop: 120,
			windowInnerHeight: 800,
		});

		expect(metrics.viewportOffsetTop).toBe(44);
		expect(metrics.keyboardVisible).toBe(false);
		expect(metrics.keyboardHeight).toBe(0);
		expect(metrics.viewportOccluded).toBe(false);
	});
});

describe('computeEffectiveViewportWidth', () => {
	it('returns the minimum positive width across window, document, and unzoomed visual viewport', () => {
		expect(
			computeEffectiveViewportWidth({
				windowInnerWidth: 466,
				documentClientWidth: 466,
				visualViewportWidth: 382,
				visualViewportScale: 1,
			}),
		).toBe(382);
	});

	it('ignores visualViewportWidth when zoomed in', () => {
		expect(
			computeEffectiveViewportWidth({
				windowInnerWidth: 951,
				documentClientWidth: 951,
				visualViewportWidth: 475,
				visualViewportScale: 2,
			}),
		).toBe(951);
	});

	it('returns undefined when no finite positive widths are present', () => {
		expect(
			computeEffectiveViewportWidth({
				windowInnerWidth: 0,
				documentClientWidth: Number.NaN,
				visualViewportWidth: -10,
			}),
		).toBeUndefined();
	});

	it('shares tiny-width, tolerance, and no-VisualViewport rules with width confinement', () => {
		expect(
			computeEffectiveViewportWidth({
				windowInnerWidth: 466,
				documentClientWidth: 466,
				visualViewportWidth: 120,
				visualViewportScale: 1,
			}),
		).toBe(466);

		expect(
			computeEffectiveViewportWidth({
				windowInnerWidth: 382,
				documentClientWidth: 382,
				visualViewportWidth: 376,
				visualViewportScale: 1,
			}),
		).toBe(382);

		expect(
			computeEffectiveViewportWidth({
				windowInnerWidth: 466,
				documentClientWidth: 466,
			}),
		).toBe(466);
	});
});

describe('computeMobileViewportWidthMetrics', () => {
	it('returns unconstrained metrics when visual width matches layout width', () => {
		expect(
			computeMobileViewportWidthMetrics({
				windowInnerWidth: 382,
				documentClientWidth: 382,
				visualViewportWidth: 382,
				visualViewportOffsetLeft: 0,
				visualViewportScale: 1,
			}),
		).toEqual({
			constrainedWidth: null,
			viewportOffsetLeft: 0,
			viewportInsetRight: 0,
			viewportCenterX: null,
		});
	});

	it('computes asymmetric horizontal confinement for iPhone Duo front-panel side controls', () => {
		expect(
			computeMobileViewportWidthMetrics({
				windowInnerWidth: 466,
				documentClientWidth: 466,
				visualViewportWidth: 382,
				visualViewportOffsetLeft: 0,
				visualViewportScale: 1,
			}),
		).toEqual({
			constrainedWidth: 382,
			viewportOffsetLeft: 0,
			viewportInsetRight: 84,
			viewportCenterX: 191,
		});

		expect(
			computeMobileViewportWidthMetrics({
				windowInnerWidth: 466,
				documentClientWidth: 466,
				visualViewportWidth: 382,
				visualViewportOffsetLeft: 84,
				visualViewportScale: 1,
			}),
		).toEqual({
			constrainedWidth: 382,
			viewportOffsetLeft: 84,
			viewportInsetRight: 0,
			viewportCenterX: 275,
		});
	});

	it('ignores sub-threshold deltas, transient tiny widths, and zoomed viewports', () => {
		expect(
			computeMobileViewportWidthMetrics({
				windowInnerWidth: 382,
				documentClientWidth: 382,
				visualViewportWidth: 376,
				visualViewportScale: 1,
			}).constrainedWidth,
		).toBeNull();

		expect(
			computeMobileViewportWidthMetrics({
				windowInnerWidth: 466,
				documentClientWidth: 466,
				visualViewportWidth: 120,
				visualViewportScale: 1,
			}).constrainedWidth,
		).toBeNull();

		expect(
			computeMobileViewportWidthMetrics({
				windowInnerWidth: 466,
				documentClientWidth: 466,
				visualViewportWidth: 300,
				visualViewportScale: 1.5,
			}).constrainedWidth,
		).toBeNull();
	});
});
