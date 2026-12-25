import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import {
	browserSurfaceDescriptor,
	TERMINAL_LAUNCHER_ID,
	type SurfaceDescriptor,
} from '$lib/workspace/surface-types';
import * as m from '$lib/paraglide/messages.js';
import { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte';
import { createWorkspaceLayoutStore } from '$lib/workspace/workspace-layout.svelte';
import { resolveUnmeasuredWorkspaceSplit } from '$lib/workspace/__tests__/workspace-geometry-test-fixtures';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte';
import type { NotificationsStore } from '$lib/stores/notifications.svelte';
import Host from './WorkspaceWindowTabStripHost.svelte';

afterEach(cleanup);

function setup() {
	const layout = createWorkspaceLayoutStore();
	const browsers = ['local', 'remote'].map((executorId) =>
		browserSurfaceDescriptor({ executorId, runtimeId: 'runtime', tabId: 'same' }),
	);
	vi.spyOn(layout, 'surface').mockImplementation((id) =>
		id === TERMINAL_LAUNCHER_ID
			? { id, type: 'terminal-launcher' }
			: (browsers.find((tab) => tab.id === id) ?? null),
	);
	const order = [...browsers.map((tab) => tab.id), TERMINAL_LAUNCHER_ID];
	const workspace = {
		layout,
		closeSurface: vi.fn<WorkspaceCoordinator['closeSurface']>().mockResolvedValue(true),
		isSurfaceCloseBlocked: (id: string) => id === browsers[0].id,
	} satisfies Pick<WorkspaceCoordinator, 'layout' | 'closeSurface' | 'isSurfaceCloseBlocked'>;
	const notifications = {
		error: vi.fn<NotificationsStore['error']>().mockReturnValue('notice'),
	} satisfies Pick<NotificationsStore, 'error'>;
	const onSelect = vi.fn();
	const onFocus = vi.fn();
	const strip = {
		windowId: 'window-main' as const,
		tabs: { order, activeId: order[0], mru: order },
		hiddenSurfaceIds: [],
		labelFor: (id: string) => browsers.find((tab) => tab.id === id)?.executorId ?? 'Launcher',
		onSelect,
		onFocus,
		dnd: new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit),
		isCurrent: true,
		readControlsWidth: () => 0,
	};
	const { rerender } = render(Host, { workspace, notifications, strip });
	Object.defineProperty(screen.getByRole('tablist', { name: 'Window views' }), 'clientWidth', {
		value: 800,
	});
	const tab = (name: string) => screen.getByRole('tab', { name });
	return { rerender, tab, workspace, notifications, strip, onSelect, onFocus, order };
}

it.each([
	['local', 'ArrowLeft', 'Launcher'],
	['Launcher', 'ArrowRight', 'local'],
	['remote', 'Home', 'local'],
	['remote', 'End', 'Launcher'],
])('moves focus from %s with %s without selecting', async (from, key, to) => {
	const { tab, onFocus, onSelect, strip } = setup();
	tab(from).focus();
	await fireEvent.keyDown(tab(from), { key });
	expect(document.activeElement).toBe(tab(to));
	expect(onFocus).toHaveBeenLastCalledWith(
		strip.tabs.order.find((id) => strip.labelFor(id) === to),
	);
	expect(onSelect).not.toHaveBeenCalled();
	expect(tab('local').getAttribute('aria-selected')).toBe('true');
});

it.each(['Enter', ' '])('selects the focused remote tab with %j', async (key) => {
	const { tab, onSelect, order } = setup();
	tab('remote').focus();
	await fireEvent.keyDown(tab('remote'), { key });
	expect(onSelect).toHaveBeenCalledExactlyOnceWith(order[1]);
});

it('distinguishes hosts for matching browser identities without a page URL', () => {
	const { tab } = setup();
	expect(tab('remote').title).toBe('remote\nHost remote');
	expect(tab('local').title).toBe('local\nHost local');
});

it('ignores Delete for a blocked tab and the launcher', async () => {
	const { tab, workspace } = setup();
	await fireEvent.keyDown(tab('local'), { key: 'Delete' });
	await fireEvent.keyDown(tab('Launcher'), { key: 'Delete' });
	expect(workspace.closeSurface).not.toHaveBeenCalled();
	expect(tab('Launcher').hasAttribute('aria-keyshortcuts')).toBe(false);
});

it('reports a late close failure without stealing focus from a different tab', async () => {
	const { rerender, tab, workspace, notifications, order, strip } = setup();
	const pending = Promise.withResolvers<boolean>();
	workspace.closeSurface.mockReturnValueOnce(pending.promise);
	const remote = tab('remote');
	remote.focus();
	await fireEvent.keyDown(remote, { key: 'Delete' });
	expect(workspace.closeSurface).toHaveBeenCalledExactlyOnceWith(order[1]);
	const remaining = order.filter((id) => id !== order[1]);
	await rerender({
		strip: { ...strip, tabs: { order: remaining, activeId: order[0], mru: remaining } },
	});
	expect(remote.isConnected).toBe(false);
	tab('Launcher').focus();
	pending.reject(new Error('Cannot close'));
	await vi.waitFor(() => expect(notifications.error).toHaveBeenCalledWith('Cannot close'));
	await tick();
	expect(document.activeElement).toBe(tab('Launcher'));
});

function closeControlOf(tab: HTMLElement): HTMLElement {
	const control = tab.querySelector<HTMLElement>('[data-workspace-window-tab-close]');
	if (!control) throw new Error('The tab has no close control');
	return control;
}

function holdClose(setupResult: ReturnType<typeof setup>) {
	const pending = Promise.withResolvers<boolean>();
	setupResult.workspace.closeSurface.mockReturnValueOnce(pending.promise);
	return pending;
}

async function dropClosedTab(setupResult: ReturnType<typeof setup>) {
	const { rerender, order, strip } = setupResult;
	const remaining = order.filter((id) => id !== order[1]);
	await rerender({
		strip: { ...strip, tabs: { order: remaining, activeId: order[0], mru: remaining } },
	});
}

async function settleClose(pending: PromiseWithResolvers<boolean>) {
	pending.resolve(true);
	await tick();
	await tick();
}

it('reports focus on pointer down and selects only on click', async () => {
	const { tab, onSelect, onFocus, order } = setup();
	await fireEvent.pointerDown(tab('remote'));
	expect(onFocus).toHaveBeenCalledExactlyOnceWith(order[1]);
	expect(onSelect).not.toHaveBeenCalled();

	await fireEvent.click(tab('remote'));
	expect(onSelect).toHaveBeenCalledExactlyOnceWith(order[1]);
	expect(onFocus).toHaveBeenCalledExactlyOnceWith(order[1]);
});

it('closes a tab from its close control without selecting it or reporting focus', async () => {
	const { tab, onSelect, onFocus, workspace, order } = setup();
	const close = closeControlOf(tab('remote'));

	await fireEvent.pointerDown(close);
	await fireEvent.click(close);

	expect(workspace.closeSurface).toHaveBeenCalledExactlyOnceWith(order[1]);
	expect(onSelect).not.toHaveBeenCalled();
	expect(onFocus).not.toHaveBeenCalled();
});

it('ignores the close control of a blocked tab and gives the launcher none', async () => {
	const { tab, onSelect, workspace } = setup();
	const close = closeControlOf(tab('local'));
	expect(close.hasAttribute('data-disabled')).toBe(true);
	expect(tab('Launcher').querySelector('[data-workspace-window-tab-close]')).toBeNull();

	await fireEvent.pointerDown(close);
	await fireEvent.click(close);

	expect(workspace.closeSurface).not.toHaveBeenCalled();
	expect(onSelect).not.toHaveBeenCalled();
});

it('neither selects nor closes a tab on a middle click', async () => {
	const { tab, onSelect, onFocus, workspace, order } = setup();
	const remote = tab('remote');
	const close = closeControlOf(remote);

	await fireEvent.pointerDown(remote, { button: 1 });
	await fireEvent.pointerUp(remote, { button: 1 });
	await fireEvent(remote, new MouseEvent('auxclick', { bubbles: true, button: 1 }));
	await fireEvent.pointerDown(close, { button: 1 });
	await fireEvent.pointerUp(close, { button: 1 });
	await fireEvent(close, new MouseEvent('auxclick', { bubbles: true, button: 1 }));

	expect(workspace.closeSurface).not.toHaveBeenCalled();
	expect(onSelect).not.toHaveBeenCalled();
	expect(onFocus).toHaveBeenCalledExactlyOnceWith(order[1]);
});

it('keeps the arrow keys in tab order for a right-to-left document', async () => {
	const { tab, onSelect } = setup();
	document.documentElement.dir = 'rtl';
	try {
		tab('remote').focus();
		await fireEvent.keyDown(tab('remote'), { key: 'ArrowLeft' });
		expect(document.activeElement).toBe(tab('local'));

		await fireEvent.keyDown(tab('local'), { key: 'ArrowRight' });
		expect(document.activeElement).toBe(tab('remote'));
		expect(onSelect).not.toHaveBeenCalled();
	} finally {
		document.documentElement.dir = 'ltr';
	}
});

it('moves focus to the selected tab when the focused tab closes', async () => {
	const setupResult = setup();
	const { tab, workspace, order } = setupResult;
	const pending = holdClose(setupResult);

	tab('remote').focus();
	await fireEvent.keyDown(tab('remote'), { key: 'Delete' });
	expect(workspace.closeSurface).toHaveBeenCalledExactlyOnceWith(order[1]);
	await dropClosedTab(setupResult);
	await settleClose(pending);

	expect(document.activeElement).toBe(tab('local'));
});

it('moves focus to the selected tab of its own window when the focused tab of a window that is not current closes', async () => {
	const setupResult = setup();
	const { rerender, tab, strip } = setupResult;
	await rerender({ strip: { ...strip, isCurrent: false } });
	const pending = holdClose(setupResult);

	tab('remote').focus();
	await fireEvent.keyDown(tab('remote'), { key: 'Delete' });
	await dropClosedTab({ ...setupResult, strip: { ...strip, isCurrent: false } });
	await settleClose(pending);

	expect(document.activeElement).toBe(tab('local'));
});

it('returns focus to the element focused before the tab when focus is lost while the tab closes', async () => {
	const setupResult = setup();
	const { tab } = setupResult;
	const earlier = document.createElement('button');
	document.body.append(earlier);
	try {
		const pending = holdClose(setupResult);
		earlier.focus();
		const remote = tab('remote');
		remote.focus();
		await fireEvent.keyDown(remote, { key: 'Delete' });
		remote.blur();
		expect(document.activeElement).toBe(document.body);
		await dropClosedTab(setupResult);
		await settleClose(pending);

		expect(document.activeElement).toBe(earlier);
	} finally {
		earlier.remove();
	}
});

it('focuses the selected tab when a tab closes while nothing has focus', async () => {
	const setupResult = setup();
	const { tab, workspace, order } = setupResult;
	const pending = holdClose(setupResult);
	expect(document.activeElement).toBe(document.body);

	await fireEvent.click(closeControlOf(tab('remote')));
	expect(workspace.closeSurface).toHaveBeenCalledExactlyOnceWith(order[1]);
	await dropClosedTab(setupResult);
	await settleClose(pending);

	expect(document.activeElement).toBe(tab('local'));
});

it('leaves focus alone when a tab closes while nothing has focus in a window that is not current', async () => {
	const setupResult = setup();
	const { rerender, tab, strip } = setupResult;
	await rerender({ strip: { ...strip, isCurrent: false } });
	const pending = holdClose(setupResult);

	await fireEvent.click(closeControlOf(tab('remote')));
	await dropClosedTab({ ...setupResult, strip: { ...strip, isCurrent: false } });
	await settleClose(pending);

	expect(document.activeElement).toBe(document.body);
});

it('keeps focus on another element while a different tab closes from its close control', async () => {
	const setupResult = setup();
	const { tab } = setupResult;
	const earlier = document.createElement('button');
	document.body.append(earlier);
	try {
		const pending = holdClose(setupResult);
		earlier.focus();

		await fireEvent.pointerDown(closeControlOf(tab('remote')));
		await fireEvent.click(closeControlOf(tab('remote')));
		await dropClosedTab(setupResult);
		await settleClose(pending);

		expect(document.activeElement).toBe(earlier);
	} finally {
		earlier.remove();
	}
});

it('leaves focus on a tab whose close is refused', async () => {
	const { tab, workspace, order } = setup();
	workspace.closeSurface.mockResolvedValueOnce(false);

	tab('remote').focus();
	await fireEvent.keyDown(tab('remote'), { key: 'Delete' });
	await tick();

	expect(workspace.closeSurface).toHaveBeenCalledExactlyOnceWith(order[1]);
	expect(document.activeElement).toBe(tab('remote'));
});

it('reports a close that fails without an Error with the generic message', async () => {
	const { tab, workspace, notifications } = setup();
	workspace.closeSurface.mockRejectedValueOnce('offline');

	tab('remote').focus();
	await fireEvent.keyDown(tab('remote'), { key: 'Delete' });

	await vi.waitFor(() =>
		expect(notifications.error).toHaveBeenCalledWith(m.workspace_open_failed()),
	);
});

it('adds the page URL, the file path and the Chat project to tooltips', () => {
	const layout = createWorkspaceLayoutStore();
	const page = browserSurfaceDescriptor({ executorId: 'local', runtimeId: 'r', tabId: 'one' });
	const file = {
		id: 'file:main',
		type: 'file',
		fileSessionId: 'main',
	} as const satisfies SurfaceDescriptor;
	const chat = {
		id: 'chat-view:window-main',
		type: 'chat',
		chatId: 'chat-a',
	} as const satisfies SurfaceDescriptor;
	const descriptors: Record<string, SurfaceDescriptor> = {
		[page.id]: page,
		[file.id]: file,
		[chat.id]: chat,
	};
	vi.spyOn(layout, 'surface').mockImplementation((id) => descriptors[id] ?? null);
	const order = [page.id, file.id, chat.id];
	const workspace = {
		layout,
		closeSurface: vi.fn<WorkspaceCoordinator['closeSurface']>().mockResolvedValue(true),
		isSurfaceCloseBlocked: () => false,
		moveTabToWindow: vi.fn<WorkspaceCoordinator['moveTabToWindow']>().mockResolvedValue(undefined),
	};
	const notifications = {
		error: vi.fn<NotificationsStore['error']>().mockReturnValue('notice'),
	} satisfies Pick<NotificationsStore, 'error'>;
	const labels: Record<string, string> = {
		[page.id]: 'Page',
		[file.id]: 'Main',
		[chat.id]: 'Talk',
	};
	render(Host, {
		workspace,
		notifications,
		browserTabs: {
			tab: () => ({ url: 'https://example.test/docs' }),
			executorLabel: (id) => `Host ${id}`,
		},
		fileSessions: { get: () => ({ fullPath: '/project/src/main.ts' }) },
		chatSessions: { byId: { 'chat-a': { projectPath: '/project' } } },
		strip: {
			windowId: 'window-main',
			tabs: { order, activeId: page.id, mru: order },
			hiddenSurfaceIds: [],
			labelFor: (id: string) => labels[id] ?? id,
			onSelect: vi.fn(),
			dnd: new WorkspaceWindowDndController(layout, resolveUnmeasuredWorkspaceSplit),
			isCurrent: true,
			readControlsWidth: () => 0,
		},
	});

	const titles = Object.fromEntries(
		screen.getAllByRole('tab').map((tab) => [tab.getAttribute('aria-label'), tab.title]),
	);
	expect(titles).toEqual({
		Page: 'Page\nhttps://example.test/docs\nHost local',
		Main: '/project/src/main.ts',
		Talk: 'Talk\n/project\nchat-a',
	});
});
