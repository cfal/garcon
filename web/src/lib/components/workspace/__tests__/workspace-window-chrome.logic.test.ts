import { describe, expect, it } from 'vitest';
import {
	DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
	workspaceWindowTitlebarMetrics,
} from '../workspace-window-chrome.js';

describe('workspaceWindowTitlebarMetrics', () => {
	it.each([
		[-2, 38, 26, 13, 11],
		[-1, 39, 27, 13, 12],
		[0, 40, 28, 14, 12],
		[1, 41, 29, 14, 12],
		[2, 42, 30, 15, 13],
		[3, 43, 31, 15, 13],
		[4, 44, 32, 16, 13],
		[5, 45, 33, 16, 14],
		[6, 46, 34, 17, 14],
	] as const)(
		'maps a %ipx adjustment to coordinated chrome metrics',
		(delta, heightPx, controlSizePx, iconSizePx, labelFontSizePx) => {
			expect(workspaceWindowTitlebarMetrics(delta)).toEqual({
				heightPx,
				controlSizePx,
				compactControlSizePx: controlSizePx - 4,
				iconSizePx,
				labelFontSizePx,
				tabClosePaddingInlineEndPx: controlSizePx + 4,
				inlineCloseReservedWidthPx: controlSizePx - 4,
			});
		},
	);

	it('falls back to the default metrics outside the persisted setting contract', () => {
		expect(workspaceWindowTitlebarMetrics(7)).toBe(DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS);
	});

	it('scales titlebar metrics with UI zoom and display density', () => {
		expect(workspaceWindowTitlebarMetrics(0, 1, 1)).toBe(DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS);
		const compact = workspaceWindowTitlebarMetrics(0, 1, 0.85);
		expect(compact.heightPx).toBe(34);
		expect(compact.labelFontSizePx).toBe(12);
		expect(compact.iconSizePx).toBe(14);
		const zoomedOut = workspaceWindowTitlebarMetrics(0, 0.85, 1);
		expect(zoomedOut.heightPx).toBe(34);
		expect(zoomedOut.labelFontSizePx).toBe(10);
		expect(zoomedOut.iconSizePx).toBe(12);
		const zoomedIn = workspaceWindowTitlebarMetrics(0, 1.25, 1);
		expect(zoomedIn.heightPx).toBe(50);
		expect(zoomedIn.labelFontSizePx).toBe(15);
		expect(zoomedIn.iconSizePx).toBe(18);
	});
});
