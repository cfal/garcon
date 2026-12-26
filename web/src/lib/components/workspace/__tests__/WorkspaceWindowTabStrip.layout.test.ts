import { cleanup } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness.js';
import { windowNodeById } from '$lib/workspace/window-tree.js';
import { DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS } from '../workspace-window-chrome.js';
import {
	CHAT_SURFACE_ID,
	createTabStripHarness,
	EVEN_WIDTHS,
	GIT_SURFACE_ID,
	surfaces,
} from './tab-strip-test-harness.js';

const MAIN = 'window-main' as const;
const LAUNCHER = surfaces.launcher.id;
const EVERY_TAB = [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER];

let uninstallObserver: () => void;

beforeEach(() => {
	uninstallObserver = installResizeObserverHarness();
});

afterEach(() => {
	cleanup();
	uninstallObserver();
	vi.restoreAllMocks();
});

const wide = { viewportWidth: 400, tabWidths: EVEN_WIDTHS } as const;

function tabLabels(container: HTMLElement): string[] {
	return Array.from(container.querySelectorAll<HTMLElement>('[role="tab"]')).map(
		(tab) => tab.getAttribute('aria-label') ?? '',
	);
}

function labelModes(container: HTMLElement): Array<[string, string]> {
	return Array.from(container.querySelectorAll<HTMLElement>('[role="tab"]')).map((tab) => [
		tab.getAttribute('aria-label') ?? '',
		tab.getAttribute('data-workspace-tab-label-mode') ?? '',
	]);
}

async function nextFrame(): Promise<void> {
	await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
}

function threeTabs(activeId: string = CHAT_SURFACE_ID) {
	return createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER], activeId }],
		wide,
	);
}

async function settleFrames(): Promise<void> {
	await nextFrame();
	await nextFrame();
}

it('shows every tab with its full label and reports all of them visible while their widths fit', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);

	expect(tabLabels(strip.container)).toEqual(['Chat', 'Git', 'Launcher']);
	expect(labelModes(strip.container)).toEqual([
		['Chat', 'full'],
		['Git', 'full'],
		['Launcher', 'full'],
	]);
	expect(strip.tablist.getAttribute('data-workspace-tab-label-mode')).toBe('full');
	expect(harness.onVisibleChange).toHaveBeenCalledExactlyOnceWith(EVERY_TAB);
	expect(strip.container.querySelectorAll('[data-window-tab-measure-id]')).toHaveLength(3);
	expect(strip.container.querySelectorAll('[aria-hidden="true"] [role="tab"]')).toHaveLength(0);
	expect(strip.tab('Chat').tabIndex).toBe(0);
	expect(strip.tab('Git').tabIndex).toBe(-1);

	await settleFrames();
	expect(harness.onMeasureChange).toHaveBeenCalledExactlyOnceWith({
		naturalWidth: 304,
		viewportWidth: 400,
		controlsWidth: 0,
	});
});

it('moves other tabs into the menu as the window narrows and brings them back as it widens', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);

	await strip.resize(178);
	expect(harness.onVisibleChange).toHaveBeenCalledExactlyOnceWith(EVERY_TAB);
	expect(strip.tab('Git').querySelector('[data-workspace-window-tab-close]')).toBeNull();
	expect(strip.tab('Chat').querySelector('[data-workspace-window-tab-close]')).not.toBeNull();

	await strip.resize(147);
	expect(tabLabels(strip.container)).toEqual(['Chat', 'Git']);
	expect(harness.onVisibleChange).toHaveBeenLastCalledWith([CHAT_SURFACE_ID, GIT_SURFACE_ID]);

	await strip.resize(117);
	expect(tabLabels(strip.container)).toEqual(['Chat']);
	expect(harness.onVisibleChange).toHaveBeenLastCalledWith([CHAT_SURFACE_ID]);

	await strip.resize(87);
	expect(tabLabels(strip.container)).toEqual(['Chat', 'Git']);

	await strip.resize(27);
	expect(strip.tabs()).toEqual([]);
	expect(harness.onVisibleChange).toHaveBeenLastCalledWith([]);

	await strip.resize(400);
	expect(tabLabels(strip.container)).toEqual(['Chat', 'Git', 'Launcher']);
	expect(strip.tablist.getAttribute('data-workspace-tab-label-mode')).toBe('full');
	expect(harness.onVisibleChange).toHaveBeenLastCalledWith(EVERY_TAB);
});

it('measures again when only the titlebar metrics change', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);
	await strip.resize(50);
	expect(tabLabels(strip.container)).toEqual(['Chat']);
	const tabsBefore = windowNodeById(harness.layout.snapshot.desktopRoot, MAIN)?.tabs;
	const observerCount = ResizeObserverHarness.instances.length;

	await harness.setTitlebarMetrics(MAIN, {
		...DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		controlSizePx: 20,
	});
	await settleFrames();

	expect(labelModes(strip.container)).toEqual([
		['Chat', 'icon-only'],
		['Git', 'icon-only'],
	]);
	expect(windowNodeById(harness.layout.snapshot.desktopRoot, MAIN)?.tabs).toBe(tabsBefore);
	expect(ResizeObserverHarness.instances).toHaveLength(observerCount + 1);
});

it('measures a tab that arrives and forgets one that leaves', async () => {
	const harness = createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }],
		wide,
	);
	const strip = harness.mount(MAIN);
	await strip.resize(200);
	expect(strip.tablist.getAttribute('data-workspace-tab-label-mode')).toBe('truncated');

	await harness.relayout({
		type: 'register-surface',
		surface: surfaces.history,
		windowId: MAIN,
	});
	expect(tabLabels(strip.container)).toEqual(['Chat', 'Git', 'History']);
	expect(labelModes(strip.container)).toEqual([
		['Chat', 'truncated'],
		['Git', 'icon-only'],
		['History', 'icon-only'],
	]);
	expect(harness.onVisibleChange).toHaveBeenLastCalledWith([
		CHAT_SURFACE_ID,
		GIT_SURFACE_ID,
		surfaces.history.id,
	]);

	await harness.relayout({ type: 'remove-surface', surfaceId: surfaces.history.id });
	expect(labelModes(strip.container)).toEqual([
		['Chat', 'truncated'],
		['Git', 'truncated'],
	]);
	expect(harness.onVisibleChange).toHaveBeenLastCalledWith([CHAT_SURFACE_ID, GIT_SURFACE_ID]);
	expect(windowNodeById(harness.layout.snapshot.desktopRoot, MAIN)?.tabs.order).toEqual([
		CHAT_SURFACE_ID,
		GIT_SURFACE_ID,
	]);
});

it('publishes only the last measure when the selected tab changes right after a resize', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);
	await settleFrames();

	harness.setViewportWidth(300);
	ResizeObserverHarness.emit(strip.tablist, 300);
	await nextFrame();
	harness.setViewportWidth(230);
	await harness.relayout({
		type: 'activate-window-tab',
		windowId: MAIN,
		surfaceId: GIT_SURFACE_ID,
	});
	await settleFrames();

	expect(harness.onMeasureChange.mock.calls).toEqual([
		[{ naturalWidth: 304, viewportWidth: 400, controlsWidth: 0 }],
		[{ naturalWidth: 304, viewportWidth: 230, controlsWidth: 0 }],
	]);
});

it('moves focus to the selected tab of an inactive window too when the focused tab leaves', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN, { isCurrent: false });
	strip.tab('Git').focus();
	harness.onFocus.mockClear();

	await strip.resize(117);
	expect(document.activeElement).toBe(strip.tab('Chat'));
	expect(harness.onFocus).toHaveBeenCalledExactlyOnceWith(CHAT_SURFACE_ID);
});
