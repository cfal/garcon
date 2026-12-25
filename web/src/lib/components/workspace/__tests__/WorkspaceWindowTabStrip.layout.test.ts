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

it.each([
	[
		400,
		[
			['Chat', 'full'],
			['Git', 'full'],
			['Launcher', 'full'],
		],
	],
	[
		304,
		[
			['Chat', 'full'],
			['Git', 'full'],
			['Launcher', 'full'],
		],
	],
	[
		300,
		[
			['Chat', 'truncated'],
			['Git', 'truncated'],
			['Launcher', 'truncated'],
		],
	],
	[
		244,
		[
			['Chat', 'truncated'],
			['Git', 'truncated'],
			['Launcher', 'truncated'],
		],
	],
	[
		243,
		[
			['Chat', 'truncated'],
			['Git', 'icon-only'],
			['Launcher', 'icon-only'],
		],
	],
	[
		178,
		[
			['Chat', 'truncated'],
			['Git', 'icon-only'],
			['Launcher', 'icon-only'],
		],
	],
	[
		147,
		[
			['Chat', 'truncated'],
			['Git', 'icon-only'],
		],
	],
	[117, [['Chat', 'truncated']]],
	[88, [['Chat', 'truncated']]],
	[
		87,
		[
			['Chat', 'icon-only'],
			['Git', 'icon-only'],
		],
	],
	[57, [['Chat', 'icon-only']]],
	[28, [['Chat', 'icon-only']]],
	[27, []],
] as const)('at %i px labels tabs %j with a Chat selected', async (viewportWidth, modes) => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);
	await strip.resize(viewportWidth);

	expect(labelModes(strip.container)).toEqual(modes);
});

it.each([
	[
		243,
		[
			['Chat', 'icon-only'],
			['Git', 'icon-only'],
			['Launcher', 'icon-only'],
		],
	],
	[
		88,
		[
			['Chat', 'icon-only'],
			['Git', 'icon-only'],
			['Launcher', 'icon-only'],
		],
	],
	[
		80,
		[
			['Chat', 'icon-only'],
			['Git', 'icon-only'],
		],
	],
	[50, [['Git', 'icon-only']]],
	[27, []],
] as const)('at %i px labels tabs %j with Git selected', async (viewportWidth, modes) => {
	const harness = threeTabs(GIT_SURFACE_ID);
	const strip = harness.mount(MAIN);
	await strip.resize(viewportWidth);

	expect(labelModes(strip.container)).toEqual(modes);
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

it('measures again when the selected tab changes', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);
	await strip.resize(147);
	expect(tabLabels(strip.container)).toEqual(['Chat', 'Git']);

	await harness.relayout({
		type: 'activate-window-tab',
		windowId: MAIN,
		surfaceId: GIT_SURFACE_ID,
	});

	expect(labelModes(strip.container)).toEqual([
		['Chat', 'icon-only'],
		['Git', 'icon-only'],
		['Launcher', 'icon-only'],
	]);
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

it('measures again after a tab is renamed', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);
	await settleFrames();
	const firstObserver = ResizeObserverHarness.instances[0];

	harness.setTabWidths(new Map([...EVEN_WIDTHS, [GIT_SURFACE_ID, 400]]));
	await harness.rename(GIT_SURFACE_ID, 'Repository workbench with a long name');
	await settleFrames();

	expect(tabLabels(strip.container)).toEqual([
		'Chat',
		'Repository workbench with a long name',
		'Launcher',
	]);
	expect(strip.tablist.getAttribute('data-workspace-tab-label-mode')).toBe('truncated');
	expect(harness.onMeasureChange).toHaveBeenLastCalledWith({
		naturalWidth: 604,
		viewportWidth: 400,
		controlsWidth: 0,
	});
	expect(firstObserver?.observed.size).toBe(0);
	expect(ResizeObserverHarness.instances).toHaveLength(2);
	expect(ResizeObserverHarness.instances[1]?.observed.size).toBe(5);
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

it('measures once per frame with the latest width and the current controls width', async () => {
	const harness = threeTabs();
	const controlsWidth = { value: 56 };
	const readControlsWidth = vi.fn(() => controlsWidth.value);
	const strip = harness.mount(MAIN, { readControlsWidth });
	await settleFrames();
	const measuresAtMount = readControlsWidth.mock.calls.length;

	harness.setViewportWidth(230);
	ResizeObserverHarness.emit(strip.tablist, 230);
	controlsWidth.value = 42;
	harness.setViewportWidth(147);
	ResizeObserverHarness.emit(strip.tablist, 147);
	await settleFrames();

	expect(readControlsWidth).toHaveBeenCalledTimes(measuresAtMount + 1);
	expect(harness.onMeasureChange.mock.calls).toEqual([
		[{ naturalWidth: 304, viewportWidth: 400, controlsWidth: 56 }],
		[{ naturalWidth: 304, viewportWidth: 147, controlsWidth: 42 }],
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

it('restores Chat focus when a second tab replaces the sole-tab menu arrangement', async () => {
	const harness = createTabStripHarness([{ id: MAIN, order: [CHAT_SURFACE_ID] }], wide);
	const strip = harness.mount(MAIN);
	await strip.resize(400);
	const previousTab = strip.tab('Chat');
	previousTab.focus();

	await harness.relayout({
		type: 'register-surface',
		surface: surfaces.git,
		windowId: MAIN,
	});
	await tick();
	await nextFrame();

	const currentTab = strip.tab('Chat');
	expect(currentTab).not.toBe(previousTab);
	expect(document.activeElement).toBe(currentTab);
});

it('restores Chat focus when closing the other tab restores the sole-tab menu arrangement', async () => {
	const harness = createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }],
		wide,
	);
	const strip = harness.mount(MAIN);
	await strip.resize(400);
	const previousTab = strip.tab('Chat');
	previousTab.focus();

	await harness.relayout({ type: 'remove-surface', surfaceId: GIT_SURFACE_ID });
	await tick();
	await nextFrame();

	const currentTab = strip.tab('Chat');
	expect(currentTab).not.toBe(previousTab);
	expect(document.activeElement).toBe(currentTab);
});

it('moves focus to the selected tab when the focused tab leaves the strip', async () => {
	const harness = threeTabs();
	const strip = harness.mount(MAIN);
	strip.tab('Git').focus();
	harness.onFocus.mockClear();

	await strip.resize(178);
	expect(document.activeElement).toBe(strip.tab('Git'));
	expect(harness.onFocus).not.toHaveBeenCalled();

	await strip.resize(117);
	expect(document.activeElement).toBe(strip.tab('Chat'));
	expect(harness.onFocus).toHaveBeenCalledExactlyOnceWith(CHAT_SURFACE_ID);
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
