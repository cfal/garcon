import { cleanup, fireEvent } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import * as m from '$lib/paraglide/messages.js';
import { WORKSPACE_DRAG_MIME } from '$lib/workspace/window-dnd.svelte.js';
import {
	CHAT_SURFACE_ID,
	createTabStripHarness,
	GIT_SURFACE_ID,
	surfaces,
} from './tab-strip-test-harness.js';
import type { SurfaceDescriptor } from '$lib/workspace/surface-types.js';

const MAIN = 'window-main' as const;
const OTHER = 'window-other' as const;
const LAUNCHER = surfaces.launcher.id;

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

function dragHarness(
	windows: Parameters<typeof createTabStripHarness>[0],
	catalog?: readonly SurfaceDescriptor[],
) {
	return createTabStripHarness(windows, { catalog, viewportWidth: 400 });
}

async function drag(
	type: string,
	target: HTMLElement,
	init: { clientX?: number } = {},
): Promise<DataTransfer> {
	const dataTransfer = new DataTransfer();
	const event = new DragEvent(type, { bubbles: true, cancelable: true });
	Object.defineProperties(event, {
		clientX: { value: init.clientX ?? 0 },
		dataTransfer: { value: dataTransfer },
	});
	target.dispatchEvent(event);
	await tick();
	return dataTransfer;
}

function spanningHundredPixels(element: HTMLElement): void {
	element.getBoundingClientRect = () => new DOMRect(0, 0, 100, 28);
}

function indicatorOn(element: HTMLElement): string | null {
	return (
		element
			.querySelector('[data-workspace-tab-drop-position]')
			?.getAttribute('data-workspace-tab-drop-position') ?? null
	);
}

it('offers only placed surfaces for dragging and never the measurement copies', () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER] }]);
	const strip = harness.mount(MAIN);

	expect(strip.tab('Chat').getAttribute('draggable')).toBe('true');
	expect(strip.tab('Git').getAttribute('draggable')).toBe('true');
	expect(strip.tab('Launcher').hasAttribute('draggable')).toBe(false);
	for (const copy of strip.container.querySelectorAll('[data-window-tab-measure-id] button')) {
		expect(copy.hasAttribute('draggable')).toBe(false);
	}
});

it('keeps an empty Chat tab still', () => {
	const harness = dragHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID] }],
		[{ id: CHAT_SURFACE_ID, type: 'chat', chatId: null }],
	);
	const strip = harness.mount(MAIN);

	expect(strip.tab('Chat').hasAttribute('draggable')).toBe(false);
});

it('moves a tab to the start when it is dropped on the leading half of the first tab', async () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER] }]);
	const strip = harness.mount(MAIN);
	spanningHundredPixels(strip.tab('Chat'));

	const transfer = await drag('dragstart', strip.tab('Git'));
	expect(harness.dnd.payload).toEqual({
		kind: 'surface-tab',
		surfaceId: GIT_SURFACE_ID,
		sourceWindowId: MAIN,
		sourceIndex: 1,
	});
	expect(transfer.effectAllowed).toBe('move');
	expect(transfer.getData(WORKSPACE_DRAG_MIME)).toBe('1');

	await drag('dragover', strip.tab('Chat'), { clientX: 20 });
	expect(indicatorOn(strip.tab('Chat'))).toBe('before');
	expect(indicatorOn(strip.tab('Git'))).toBeNull();

	await drag('drop', strip.tab('Chat'), { clientX: 20 });
	expect(harness.workspace.moveTabToWindow).toHaveBeenCalledExactlyOnceWith(
		GIT_SURFACE_ID,
		MAIN,
		0,
	);
	expect(harness.dnd.payload).toBeNull();
	expect(indicatorOn(strip.tab('Chat'))).toBeNull();
	expect(harness.onSelect).not.toHaveBeenCalled();
	expect(harness.notifications.error).not.toHaveBeenCalled();
});

it('moves a tab to the end when it is dropped on the trailing half of the last tab', async () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER] }]);
	const strip = harness.mount(MAIN);
	spanningHundredPixels(strip.tab('Launcher'));

	await drag('dragstart', strip.tab('Git'));
	await drag('dragover', strip.tab('Launcher'), { clientX: 80 });
	expect(indicatorOn(strip.tab('Launcher'))).toBe('after');

	await drag('drop', strip.tab('Launcher'), { clientX: 80 });
	expect(harness.workspace.moveTabToWindow).toHaveBeenCalledExactlyOnceWith(
		GIT_SURFACE_ID,
		MAIN,
		2,
	);
	expect(harness.dnd.activeTarget).toBeNull();
});

it.each([
	['Chat', 80, 'after'],
	['Git', 20, 'before'],
])(
	'leaves a tab in place when it is dropped where it already is on %s',
	async (label, x, position) => {
		const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER] }]);
		const strip = harness.mount(MAIN);
		spanningHundredPixels(strip.tab(label));

		await drag('dragstart', strip.tab('Git'));
		await drag('dragover', strip.tab(label), { clientX: x });
		expect(indicatorOn(strip.tab(label))).toBe(position);

		await drag('drop', strip.tab(label), { clientX: x });
		expect(harness.workspace.moveTabToWindow).not.toHaveBeenCalled();
		expect(harness.dnd.payload).toBeNull();
	},
);

it('moves a tab to the end when it is dropped on the empty part of the strip', async () => {
	const harness = dragHarness([
		{ id: MAIN, order: [GIT_SURFACE_ID, LAUNCHER, CHAT_SURFACE_ID], activeId: GIT_SURFACE_ID },
	]);
	const strip = harness.mount(MAIN);

	await drag('dragstart', strip.tab('Git'));
	await drag('dragover', strip.tablist, { clientX: 380 });
	expect(harness.dnd.activeTarget).toMatchObject({ kind: 'tab', windowId: MAIN, index: 2 });

	await drag('drop', strip.tablist, { clientX: 380 });
	expect(harness.workspace.moveTabToWindow).toHaveBeenCalledExactlyOnceWith(
		GIT_SURFACE_ID,
		MAIN,
		2,
	);
});

it('ignores drops when nothing is being dragged', async () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }]);
	const strip = harness.mount(MAIN);

	await drag('drop', strip.tab('Chat'));
	await drag('drop', strip.tablist);

	expect(harness.workspace.moveTabToWindow).not.toHaveBeenCalled();
});

it('clears the drop indicator when a drag ends without a drop', async () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }]);
	const strip = harness.mount(MAIN);
	spanningHundredPixels(strip.tab('Chat'));

	await drag('dragstart', strip.tab('Git'));
	await drag('dragover', strip.tab('Chat'), { clientX: 20 });
	expect(indicatorOn(strip.tab('Chat'))).toBe('before');

	await drag('dragend', strip.tab('Git'));
	expect(harness.dnd.payload).toBeNull();
	expect(indicatorOn(strip.tab('Chat'))).toBeNull();
});

it.each([
	[new Error('Too many windows'), 'Too many windows'],
	['boom', m.workspace_open_failed()],
])('reports a failed move (%j) and still ends the drag', async (failure, message) => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }]);
	const strip = harness.mount(MAIN);
	spanningHundredPixels(strip.tab('Chat'));
	vi.mocked(harness.workspace.moveTabToWindow).mockRejectedValueOnce(failure);

	await drag('dragstart', strip.tab('Git'));
	await drag('drop', strip.tab('Chat'), { clientX: 20 });

	expect(harness.notifications.error).toHaveBeenCalledExactlyOnceWith(message);
	expect(harness.dnd.payload).toBeNull();
});

it('moves a tab into another window when it is dropped there', async () => {
	const harness = dragHarness([
		{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] },
		{ id: OTHER, order: [surfaces.files.id] },
	]);
	const main = harness.mount(MAIN);
	const other = harness.mount(OTHER);
	spanningHundredPixels(other.tab('Files'));

	await drag('dragstart', main.tab('Git'));
	await drag('dragover', other.tab('Files'), { clientX: 80 });
	expect(harness.dnd.activeTarget).toMatchObject({
		kind: 'tab',
		windowId: OTHER,
		index: 1,
		referenceSurfaceId: surfaces.files.id,
		position: 'after',
	});
	expect(indicatorOn(other.tab('Files'))).toBe('after');
	expect(indicatorOn(main.tab('Chat'))).toBeNull();

	await drag('drop', other.tab('Files'), { clientX: 80 });
	expect(harness.workspace.moveTabToWindow).toHaveBeenCalledExactlyOnceWith(
		GIT_SURFACE_ID,
		OTHER,
		1,
	);
});

it('takes a tab out of another window when it is dropped on this strip', async () => {
	const harness = dragHarness([
		{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] },
		{ id: OTHER, order: [surfaces.files.id] },
	]);
	const main = harness.mount(MAIN);
	const other = harness.mount(OTHER);

	await drag('dragstart', other.tab('Files'));
	await drag('dragover', main.tablist, { clientX: 380 });
	await drag('drop', main.tablist, { clientX: 380 });

	expect(harness.workspace.moveTabToWindow).toHaveBeenCalledExactlyOnceWith(
		surfaces.files.id,
		MAIN,
		2,
	);
});

it('still asks to move a tab that closed during its drag', async () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER] }]);
	const strip = harness.mount(MAIN);
	spanningHundredPixels(strip.tab('Launcher'));

	await drag('dragstart', strip.tab('Git'));
	await harness.relayout({ type: 'remove-surface', surfaceId: GIT_SURFACE_ID });
	expect(strip.container.querySelector(`[aria-label="Git"]`)).toBeNull();
	expect(harness.dnd.payload).toMatchObject({ kind: 'surface-tab', surfaceId: GIT_SURFACE_ID });

	await drag('dragover', strip.tab('Launcher'), { clientX: 80 });
	await drag('drop', strip.tab('Launcher'), { clientX: 80 });

	expect(harness.workspace.moveTabToWindow).toHaveBeenCalledExactlyOnceWith(
		GIT_SURFACE_ID,
		MAIN,
		2,
	);
});

it('drops onto a tab that arrived during a drag', async () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }]);
	const strip = harness.mount(MAIN);

	await drag('dragstart', strip.tab('Git'));
	await harness.relayout({
		type: 'register-surface',
		surface: surfaces.history,
		windowId: MAIN,
	});
	spanningHundredPixels(strip.tab('History'));

	await drag('dragover', strip.tab('History'), { clientX: 80 });
	expect(indicatorOn(strip.tab('History'))).toBe('after');
	await drag('drop', strip.tab('History'), { clientX: 80 });

	expect(harness.workspace.moveTabToWindow).toHaveBeenCalledExactlyOnceWith(
		GIT_SURFACE_ID,
		MAIN,
		2,
	);
});

it('does not start a drag from a touch pointer or the keyboard', async () => {
	const harness = dragHarness([{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }]);
	const strip = harness.mount(MAIN);

	await fireEvent.pointerDown(strip.tab('Git'), { pointerType: 'touch', pointerId: 1 });
	await fireEvent.pointerMove(strip.tab('Git'), {
		pointerType: 'touch',
		pointerId: 1,
		clientX: 40,
	});
	await fireEvent.pointerUp(strip.tab('Git'), { pointerType: 'touch', pointerId: 1 });
	await fireEvent.keyDown(strip.tab('Git'), { key: 'ArrowRight', ctrlKey: true });

	expect(harness.dnd.payload).toBeNull();
	expect(harness.workspace.moveTabToWindow).not.toHaveBeenCalled();
});
