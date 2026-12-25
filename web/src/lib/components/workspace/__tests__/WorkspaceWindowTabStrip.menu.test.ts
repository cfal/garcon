import { cleanup, fireEvent, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { installResizeObserverHarness } from '$lib/components/shared/__tests__/resize-observer-harness.js';
import {
	CHAT_SURFACE_ID,
	createTabStripHarness,
	EVEN_WIDTHS,
	GIT_SURFACE_ID,
	surfaces,
} from './tab-strip-test-harness.js';

const MAIN = 'window-main' as const;
const LAUNCHER = surfaces.launcher.id;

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

function soleChatTab() {
	const harness = createTabStripHarness([{ id: MAIN, order: [CHAT_SURFACE_ID] }], wide);
	return { harness, strip: harness.mount(MAIN) };
}

function addTabStop(label: string, container?: HTMLElement): HTMLButtonElement {
	const button = document.createElement('button');
	button.textContent = label;
	if (container) container.before(button);
	else document.body.append(button);
	return button;
}

async function openContextMenu(target: HTMLElement): Promise<HTMLElement> {
	await fireEvent.contextMenu(target);
	return screen.findByRole('menu');
}

async function expectMenuClosed(): Promise<void> {
	await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
}

it('opens one menu for the sole tab from the tab and from the trailing space', async () => {
	const { strip } = soleChatTab();
	expect(strip.tablist.hasAttribute('disabled')).toBe(false);

	const menu = await openContextMenu(strip.tablist);
	expect(menu.dataset.workspaceWindowTabContextMenu).toBe(CHAT_SURFACE_ID);
	expect(screen.getAllByRole('menuitem', { name: 'Close tab' })).toHaveLength(1);

	await fireEvent.keyDown(document, { key: 'Escape' });
	await expectMenuClosed();

	const tabMenu = await openContextMenu(strip.tab('Chat'));
	expect(tabMenu.dataset.workspaceWindowTabContextMenu).toBe(CHAT_SURFACE_ID);
});

it('returns focus to the selected tab when the sole-tab menu closes', async () => {
	const { strip } = soleChatTab();
	await openContextMenu(strip.tablist);
	expect(document.activeElement).not.toBe(strip.tab('Chat'));

	await fireEvent.keyDown(document, { key: 'Escape' });
	await expectMenuClosed();
	expect(document.activeElement).toBe(strip.tab('Chat'));
});

it.each([
	['Tab', false],
	['Shift+Tab', true],
])(
	'closes the sole-tab menu on %s pressed on the tab and moves focus past it',
	async (_key, shift) => {
		const { strip } = soleChatTab();
		const before = addTabStop('Before', strip.container);
		const after = addTabStop('After');
		try {
			strip.tab('Chat').focus();
			await openContextMenu(strip.tab('Chat'));
			expect(document.activeElement).toBe(strip.tab('Chat'));

			await fireEvent.keyDown(strip.tab('Chat'), { key: 'Tab', shiftKey: shift });
			await expectMenuClosed();

			expect(document.activeElement).toBe(shift ? before : after);
		} finally {
			before.remove();
			after.remove();
		}
	},
);

it('closes the sole-tab menu on Tab pressed inside it and moves focus past the selected tab', async () => {
	const { strip } = soleChatTab();
	const after = addTabStop('After');
	try {
		await openContextMenu(strip.tablist);
		const item = await screen.findByRole('menuitem', { name: 'Close tab' });
		item.focus();

		await fireEvent.keyDown(item, { key: 'Tab' });
		await expectMenuClosed();

		expect(document.activeElement).toBe(after);
	} finally {
		after.remove();
	}
});

it('leaves focus where a press outside the sole-tab menu put it', async () => {
	const { strip } = soleChatTab();
	const outside = addTabStop('Outside');
	try {
		await openContextMenu(strip.tablist);
		await fireEvent.pointerDown(outside, { clientX: 50, clientY: 50 });
		await expectMenuClosed();
		await tick();

		expect(document.activeElement).not.toBe(strip.tab('Chat'));
	} finally {
		outside.remove();
	}
});

it('keeps focus in a dialog opened from the sole-tab menu', async () => {
	const { strip } = soleChatTab();
	await openContextMenu(strip.tablist);
	const dialog = document.createElement('div');
	dialog.dataset.slot = 'dialog-content';
	const dialogButton = document.createElement('button');
	dialogButton.textContent = 'Dialog action';
	dialog.append(dialogButton);
	try {
		const closeItem = await screen.findByRole('menuitem', { name: 'Close tab' });
		closeItem.addEventListener(
			'click',
			() => {
				document.body.append(dialog);
				dialogButton.focus();
			},
			{ once: true },
		);

		await fireEvent.click(closeItem);
		await expectMenuClosed();
		await tick();
		expect(document.activeElement).toBe(dialogButton);
	} finally {
		dialog.remove();
	}
});

it('restores focus and ordinary Tab handling when the sole-tab menu reopens after an outside press', async () => {
	const { strip } = soleChatTab();
	const outside = addTabStop('Outside');
	try {
		await openContextMenu(strip.tablist);
		await fireEvent.pointerDown(outside, { clientX: 50, clientY: 50 });
		await expectMenuClosed();

		await openContextMenu(strip.tablist);
		await fireEvent.keyDown(document, { key: 'Escape' });
		await expectMenuClosed();
		const tab = strip.tab('Chat');
		expect(document.activeElement).toBe(tab);

		const event = new KeyboardEvent('keydown', {
			key: 'Tab',
			bubbles: true,
			cancelable: true,
		});
		await fireEvent(tab, event);
		expect(event.defaultPrevented).toBe(false);
	} finally {
		outside.remove();
	}
});

it('keeps the sole-tab menu and its focus restore through a press in a submenu', async () => {
	const { strip } = soleChatTab();
	const submenu = document.createElement('div');
	submenu.dataset.slot = 'context-menu-sub-content';
	submenu.dataset.contextMenuSubContent = '';
	const item = document.createElement('div');
	item.textContent = 'Submenu item';
	submenu.append(item);
	document.body.append(submenu);
	try {
		await openContextMenu(strip.tablist);
		await fireEvent.pointerDown(item, { clientX: 50, clientY: 50 });
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(screen.getByRole('menu')).toBeTruthy();

		await fireEvent.keyDown(document, { key: 'Escape' });
		await expectMenuClosed();

		expect(document.activeElement).toBe(strip.tab('Chat'));
	} finally {
		submenu.remove();
	}
});

it('closes the sole-tab menu without stealing focus when the tab shows another surface', async () => {
	const { harness, strip } = soleChatTab();
	await openContextMenu(strip.tablist);
	(await screen.findByRole('menuitem', { name: 'Close tab' })).focus();

	await harness.relayout({ type: 'set-window-chat', windowId: MAIN, chatId: 'chat-b' });

	await expectMenuClosed();
	await tick();
	expect(document.activeElement).not.toBe(strip.tab('Chat'));
});

it('closes the sole-tab menu when a second tab arrives and gives each tab its own menu', async () => {
	const { harness, strip } = soleChatTab();
	await openContextMenu(strip.tablist);

	await harness.relayout({
		type: 'register-surface',
		surface: surfaces.git,
		windowId: MAIN,
	});
	await expectMenuClosed();
	expect(strip.tabs()).toHaveLength(2);

	await fireEvent.contextMenu(strip.tablist);
	expect(screen.queryByRole('menu')).toBeNull();

	const gitMenu = await openContextMenu(strip.tab('Git'));
	expect(gitMenu.dataset.workspaceWindowTabContextMenu).toBe(GIT_SURFACE_ID);
	expect(screen.queryByRole('menuitem', { name: 'Chat' })).toBeNull();
});

it('does not reopen the sole-tab menu when a second tab arrives and closes', async () => {
	const { harness, strip } = soleChatTab();
	await openContextMenu(strip.tablist);

	await harness.relayout({
		type: 'register-surface',
		surface: surfaces.git,
		windowId: MAIN,
	});
	await expectMenuClosed();

	await harness.relayout({ type: 'remove-surface', surfaceId: GIT_SURFACE_ID });
	await tick();
	expect(screen.queryByRole('menu')).toBeNull();
	expect(strip.tabs()).toHaveLength(1);
});

it('keeps the sole-tab menu open across a rename', async () => {
	const { harness, strip } = soleChatTab();
	await openContextMenu(strip.tablist);

	await harness.rename(CHAT_SURFACE_ID, 'Renamed conversation');

	const menu = await screen.findByRole('menu');
	expect(menu.dataset.workspaceWindowTabContextMenu).toBe(CHAT_SURFACE_ID);
	expect(strip.tab('Renamed conversation').getAttribute('aria-selected')).toBe('true');
});

it('closes a tab menu when its tab moves into the menu after a resize', async () => {
	const harness = createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER] }],
		wide,
	);
	const strip = harness.mount(MAIN);
	await strip.resize(178);
	await openContextMenu(strip.tab('Git'));

	await strip.resize(117);

	await expectMenuClosed();
	expect(strip.tabs()).toHaveLength(1);

	await strip.resize(400);
	expect(screen.queryByRole('menu')).toBeNull();
});

it('does not reopen a tab menu when a new tab replaces the other tab that closed', async () => {
	const harness = createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }],
		wide,
	);
	const strip = harness.mount(MAIN);
	await openContextMenu(strip.tab('Chat'));

	await harness.relayout({ type: 'remove-surface', surfaceId: GIT_SURFACE_ID });
	await expectMenuClosed();
	expect(strip.tabs()).toHaveLength(1);

	await harness.relayout({
		type: 'register-surface',
		surface: surfaces.history,
		windowId: MAIN,
	});
	await tick();
	expect(screen.queryByRole('menu')).toBeNull();
	expect(strip.tabs()).toHaveLength(2);
});

it('closes a tab menu when the surface under its tab is replaced', async () => {
	const harness = createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }],
		wide,
	);
	const strip = harness.mount(MAIN);
	await openContextMenu(strip.tab('Chat'));

	await harness.relayout({ type: 'set-window-chat', windowId: MAIN, chatId: 'chat-b' });

	await expectMenuClosed();
	expect(strip.tab('Chat')).toBeTruthy();
});

it('keeps a tab menu open across a rename of its tab', async () => {
	const harness = createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID] }],
		wide,
	);
	const strip = harness.mount(MAIN);
	await openContextMenu(strip.tab('Git'));

	await harness.rename(GIT_SURFACE_ID, 'Repository workbench');

	expect((await screen.findByRole('menu')).dataset.workspaceWindowTabContextMenu).toBe(
		GIT_SURFACE_ID,
	);
});

it('lists hidden tabs in a tab menu and selects one from there', async () => {
	const harness = createTabStripHarness(
		[{ id: MAIN, order: [CHAT_SURFACE_ID, GIT_SURFACE_ID, LAUNCHER] }],
		wide,
	);
	const strip = harness.mount(MAIN, { hiddenSurfaceIds: [LAUNCHER] });
	await openContextMenu(strip.tab('Git'));

	const hidden = await screen.findByRole('menuitem', { name: 'Launcher' });
	expect(hidden.dataset.workspaceHiddenTabId).toBe(LAUNCHER);
	await fireEvent.click(hidden);

	expect(harness.onSelect).toHaveBeenCalledExactlyOnceWith(LAUNCHER);
});
