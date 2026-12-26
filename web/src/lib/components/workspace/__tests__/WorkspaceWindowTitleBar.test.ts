import type { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { fromStore, writable } from 'svelte/store';
import WorkspaceWindowTitleBar from '../WorkspaceWindowTitleBar.svelte';
import WorkspaceWindowAddMenu from '../WorkspaceWindowAddMenu.svelte';
import { WorkspaceWindowAddMenuState } from '../workspace-window-add-menu-state.svelte.js';
import {
	DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
	workspaceWindowTitlebarMetrics,
} from '../workspace-window-chrome.js';
import { WorkspaceWindowDndController } from '$lib/workspace/window-dnd.svelte.js';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
import { resolveUnmeasuredWorkspaceSplit } from '$lib/workspace/__tests__/workspace-geometry-test-fixtures.js';
import * as tabActions from '$lib/workspace/workspace-window-tab-actions.js';
import { createWorkspaceLayoutStore } from '$lib/workspace/workspace-layout.svelte.js';
import {
	PORTABLE_SINGLETON_KINDS,
	portableSingletonDescriptor,
	TERMINAL_LAUNCHER_ID,
} from '$lib/workspace/surface-types.js';
import type {
	DesktopWorkspaceNode,
	SurfaceDescriptor,
	WorkspaceWindowId,
	WorkspaceWindowNode,
} from '$lib/workspace/surface-types.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { FileViewSession } from '$lib/files/sessions/file-view-session.svelte.js';
import {
	installResizeObserverHarness,
	ResizeObserverHarness,
} from '$lib/components/shared/__tests__/resize-observer-harness.js';
import * as m from '$lib/paraglide/messages.js';
import { terminalDisplayName } from '$lib/terminal/sessions/terminal-display-name.js';
import type { GhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import type { WorkspaceContextStore } from '$lib/workspace/workspace-context.svelte.js';

const {
	closeSurface,
	closeWindow,
	closeOtherTabs,
	closeOtherWindows,
	createTerminal,
	activateWindow,
	toggleWindowFullscreen,
	focusSurface,
	moveTabToWindow,
	noteWindowChromeFocus,
	openSingletonAsTab,
	openTerminalSession,
	openBrowserTab,
	createBrowserTab,
	moveTabToNewWindow,
	copyToClipboard,
	notificationError,
	runtime,
} = vi.hoisted(() => ({
	activateWindow: vi.fn(),
	closeSurface: vi.fn(async () => true),
	closeWindow: vi.fn(async () => true),
	closeOtherTabs: vi.fn(async () => true),
	closeOtherWindows: vi.fn(async () => true),
	createTerminal: vi.fn(async () => 'terminal-created'),
	toggleWindowFullscreen: vi.fn(async () => undefined),
	focusSurface: vi.fn(async () => undefined),
	moveTabToWindow: vi.fn(async () => undefined),
	noteWindowChromeFocus: vi.fn(),
	openSingletonAsTab: vi.fn(async () => undefined),
	openTerminalSession: vi.fn(async () => undefined),
	openBrowserTab: vi.fn(async () => undefined),
	createBrowserTab: vi.fn(async () => ({ executorId: 'local', runtimeId: 'runtime-1', tabId: 'tab-new' })),
	moveTabToNewWindow: vi.fn(async () => undefined),
	copyToClipboard: vi.fn(async () => true),
	notificationError: vi.fn(),
	runtime: {
		transientLayers: null as TransientLayerRegistry | null,
		fullscreenWindowId: null as WorkspaceWindowId | null,
		desktopRoot: null as DesktopWorkspaceNode | null,
		currentWindowId: 'window-main' as WorkspaceWindowId,
		windowCount: 1,
		closeBlocked: true,
		surfaceCloseBlocked: false,
		processingChatIds: new Set<string>(),
		chatSessions: {} as Record<string, Pick<ChatSessionRecord, 'projectPath'>>,
		fileSessions: {} as Record<string, Pick<FileViewSession, 'fullPath'>>,
		terminalSessions: [] as Array<{
			metadata: { terminalId: string; displaySequence: number; title: string | null };
		}>,
		surfaces: {} as Record<string, SurfaceDescriptor>,
		browserDefault: 'local',
		browserTabs: [] as BrowserTabRegistry['orderedTabs'],
	},
}));

const browserHosts = fromStore(writable<BrowserTabRegistry['hosts']>([]));

vi.mock('$lib/utils/clipboard', () => ({ copyToClipboard }));

vi.mock('$lib/context', () => ({
	getWorkspaceCoordinator: () => ({
		terminalCreationExecutorIdFor: () => 'local',
		browserCreationExecutorId: runtime.browserDefault,
		layout: {
			get snapshot() {
				return {
					fullscreenWindowId: runtime.fullscreenWindowId,
					desktopRoot: runtime.desktopRoot ?? {
						type: 'window',
						id: 'window-main',
						tabs: {
							order: Object.keys(runtime.surfaces),
							activeId: Object.keys(runtime.surfaces)[0] ?? 'chat-view:window-main',
							mru: Object.keys(runtime.surfaces),
						},
					},
					surfaces: runtime.surfaces,
				};
			},
			surface: (surfaceId: string) => runtime.surfaces[surfaceId] ?? null,
		},
		get windowCount() {
			return runtime.windowCount;
		},
		get currentWindowId() {
			return runtime.currentWindowId;
		},
		isWindowCloseBlocked: () => runtime.closeBlocked,
		isOtherTabsCloseBlocked: () => runtime.closeBlocked,
		isOtherWindowsCloseBlocked: () => runtime.windowCount < 2 || runtime.closeBlocked,
		isSurfaceCloseBlocked: () => runtime.surfaceCloseBlocked,
		noteWindowChromeFocus,
		activateWindow,
		focusSurface,
		moveTabToWindow,
		moveTabToNewWindow,
		resolveSplitAdmission: () =>
			runtime.windowCount >= 4
				? { allowed: false, reason: 'resource-ceiling' as const }
				: { allowed: true as const },
		openSingletonAsTab,
		createTerminal,
		openTerminalSession,
		openBrowserTab,
		createBrowserTab,
		closeSurface,
		toggleWindowFullscreen,
		closeWindow,
		closeOtherTabs,
		closeOtherWindows,
	}),
	getChatSessions: () => ({
		get byId() {
			return runtime.chatSessions;
		},
		isChatProcessing: (chatId: string) => runtime.processingChatIds.has(chatId),
	}),
	getFileSessions: () => ({ get: (id: string) => runtime.fileSessions[id] ?? null }),
	getNotifications: () => ({ error: notificationError }),
	getBrowserTabs: () => ({
		get hosts() {
			return browserHosts.current;
		},
		get hasRemoteHosts() {
			return browserHosts.current.some((host) => host.id !== 'local' && host.available);
		},
		canCreate: (executorId: string) =>
			browserHosts.current.some((host) => host.id === executorId && host.available),
		get orderedTabs() {
			return runtime.browserTabs;
		},
		executorLabel: (executorId: string) => (executorId === 'local' ? 'Local' : 'Build Server'),
		tab: () => null,
	}) satisfies Pick<
		BrowserTabRegistry,
		'hosts' | 'hasRemoteHosts' | 'canCreate' | 'orderedTabs' | 'executorLabel' | 'tab'
	>,
	getTerminalRegistry: () => ({
		hasRemoteHosts: false,
		hosts: [{ id: 'local', label: 'Local', available: true, full: false }],
		canCreate: (executorId: string) =>
			executorId === 'local' && runtime.terminalSessions.length < 8,
		displayName: (metadata: { title: string | null; displaySequence: number }) =>
			terminalDisplayName(metadata, 'Local'),
		get orderedSessions() {
			return runtime.terminalSessions;
		},
	}),
	getGhCapability: () => ({
		forExecutor: (_executorId: string) =>
			({ hasChecked: true, available: true }) satisfies Pick<
				ReturnType<GhCapabilityStore['forExecutor']>,
				'hasChecked' | 'available'
			>,
	}),
	getWorkspaceContext: () =>
		({ currentTarget: null }) satisfies Pick<WorkspaceContextStore, 'currentTarget'>,
	getOptionalTransientLayers: () => runtime.transientLayers,
}));

const chatSurface = {
	id: 'chat-view:window-main',
	type: 'chat',
	chatId: 'chat-a',
} as const satisfies SurfaceDescriptor;
const gitSurface = {
	id: 'singleton:git',
	type: 'singleton',
	kind: 'git',
} as const satisfies SurfaceDescriptor;
const fileSurface = {
	id: 'file:file-a',
	type: 'file',
	fileSessionId: 'file-a',
} as const satisfies SurfaceDescriptor;
const terminalSurface = {
	id: 'terminal:terminal-a',
	type: 'terminal',
	terminalId: 'terminal-a',
} as const satisfies SurfaceDescriptor;
const terminalLauncherSurface = {
	id: TERMINAL_LAUNCHER_ID,
	type: 'terminal-launcher',
} as const satisfies SurfaceDescriptor;
const otherChatSurface = {
	id: 'chat-view:window-two',
	type: 'chat',
	chatId: 'chat-b',
} as const satisfies SurfaceDescriptor;
const emptyChatSurface = {
	id: 'chat-view:window-main',
	type: 'chat',
	chatId: null,
} as const satisfies SurfaceDescriptor;
const localTabActionOrder = [
	'move-left',
	'move-right',
	'move-new-left',
	'move-new-right',
	'move-new-top',
	'move-new-bottom',
	'close-other-tabs',
	'close-other-windows',
	'close-tab',
] as const;

const viewGroups = [
	{
		label: m.workspace_git_views,
		members: [
			{
				kind: 'git',
				label: () => m.workspace_open_surface({ surface: m.workspace_surface_git_workbench() }),
			},
			{
				kind: 'git-history',
				label: () => m.workspace_open_surface({ surface: m.workspace_surface_git_history() }),
			},
			{
				kind: 'git-compare',
				label: () => m.workspace_open_surface({ surface: m.workspace_surface_git_compare() }),
			},
			{
				kind: 'commit',
				label: () => m.workspace_open_surface({ surface: m.workspace_surface_commit() }),
			},
		],
	},
	{
		label: m.workspace_chat_views,
		members: [
			{ kind: 'chat-map', label: m.workspace_open_chat_map },
			{ kind: 'chat-canvas', label: m.workspace_open_chat_canvas },
			{ kind: 'chat-board', label: m.workspace_open_chat_board },
		],
	},
	{
		label: m.workspace_github_views,
		members: [{ kind: 'pull-requests', label: () => 'Open Pull Requests' }],
	},
] as const;

function workspaceWindow(
	order: readonly string[],
	activeId = order[0] ?? chatSurface.id,
): WorkspaceWindowNode {
	return {
		type: 'window',
		id: 'window-main',
		tabs: { order, activeId, mru: [activeId, ...order.filter((id) => id !== activeId)] },
	};
}

function fourWindowRoot(tabs: WorkspaceWindowNode['tabs']): DesktopWorkspaceNode {
	const otherWindow = (id: WorkspaceWindowId, surfaceId: string): WorkspaceWindowNode => ({
		type: 'window',
		id,
		tabs: { order: [surfaceId], activeId: surfaceId, mru: [surfaceId] },
	});
	return {
		type: 'partition',
		id: 'partition-root',
		direction: 'horizontal',
		ratio: 0.5,
		children: [
			{
				type: 'partition',
				id: 'partition-left',
				direction: 'vertical',
				ratio: 0.5,
				children: [
					{ type: 'window', id: 'window-main', tabs },
					otherWindow('window-two', 'terminal:two'),
				],
			},
			{
				type: 'partition',
				id: 'partition-right',
				direction: 'vertical',
				ratio: 0.5,
				children: [
					otherWindow('window-three', 'terminal:three'),
					otherWindow('window-four', 'terminal:four'),
				],
			},
		],
	};
}

function twoWindowRoot(
	mainTabs: WorkspaceWindowNode['tabs'],
	secondSurfaceId: string,
): DesktopWorkspaceNode {
	return {
		type: 'partition',
		id: 'partition-root',
		direction: 'horizontal',
		ratio: 0.5,
		children: [
			{ type: 'window', id: 'window-main', tabs: mainTabs },
			{
				type: 'window',
				id: 'window-two',
				tabs: {
					order: [secondSurfaceId],
					activeId: secondSurfaceId,
					mru: [secondSurfaceId],
				},
			},
		],
	};
}

function labelFor(surfaceId: string): string {
	if (surfaceId === chatSurface.id) return 'Chat A';
	if (surfaceId === otherChatSurface.id) return 'Chat B';
	if (surfaceId === gitSurface.id) return 'Git';
	if (surfaceId === fileSurface.id) return 'README.md';
	if (surfaceId === terminalSurface.id) return 'Tests';
	return surfaceId;
}

function renderTitleBar(
	executor: WorkspaceWindowNode,
	isCurrent = true,
	resolveLabel: (surfaceId: string) => string = labelFor,
	titlebarHeightDeltaPx = 0,
) {
	return render(WorkspaceWindowTitleBar, {
		workspaceWindow: executor,
		labelFor: resolveLabel,
		dnd: new WorkspaceWindowDndController(
			createWorkspaceLayoutStore(),
			resolveUnmeasuredWorkspaceSplit,
		),
		isCurrent,
		titlebarMetrics: workspaceWindowTitlebarMetrics(titlebarHeightDeltaPx),
	});
}

function measureTabRail(container: HTMLElement, width: number): HTMLElement {
	const viewport = container.querySelector<HTMLElement>('[data-workspace-window-tabs]')!;
	Object.defineProperty(viewport, 'clientWidth', { configurable: true, value: width });
	for (const tab of container.querySelectorAll<HTMLElement>('[data-window-tab-measure-id]')) {
		tab.getBoundingClientRect = () => DOMRect.fromRect({ width: 160 });
	}
	ResizeObserverHarness.emit(viewport, width);
	return viewport;
}

describe('WorkspaceWindowTitleBar', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		runtime.transientLayers = null;
		runtime.fullscreenWindowId = null;
		runtime.desktopRoot = null;
		runtime.currentWindowId = 'window-main';
		runtime.windowCount = 1;
		runtime.closeBlocked = true;
		runtime.surfaceCloseBlocked = false;
		runtime.processingChatIds.clear();
		runtime.chatSessions = { 'chat-a': { projectPath: '/workspace/project-a' } };
		runtime.fileSessions = {};
		runtime.terminalSessions = [];
		browserHosts.current = [];
		runtime.browserDefault = 'local';
		runtime.browserTabs = [];
		runtime.surfaces = { [chatSurface.id]: chatSurface, [gitSurface.id]: gitSurface };
		vi.stubGlobal('ResizeObserver', undefined);
	});

	afterEach(() => {
		cleanup();
		vi.unstubAllGlobals();
	});

	it.each([{ order: [chatSurface.id] }, { order: [chatSurface.id, gitSurface.id] }])(
		'projects only the opened titlebar menu ($order)',
		async ({ order }) => {
			const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
			runtime.transientLayers = layers;
			const initialNodes = document.body.childNodes.length;
			using resolve = vi.spyOn(tabActions, 'resolveWorkspaceWindowTabActions');
			renderTitleBar(workspaceWindow(order));
			expect(screen.getAllByRole('tab')).toHaveLength(order.length);
			expect(resolve).not.toHaveBeenCalled();
			expect(document.body.childNodes).toHaveLength(initialNodes + 1);

			const trigger = screen.getByRole('button', { name: m.workspace_window_actions() });
			trigger.focus();
			await fireEvent.keyDown(trigger, { key: 'ArrowDown' });
			const close = await screen.findByRole('menuitem', { name: m.workspace_close_tab() });
			expect(close.closest('[data-workspace-window-tab-menu="dropdown"]')).toBeTruthy();
			expect(resolve).toHaveBeenCalledTimes(1);
			close.focus();
			expect(layers.handleEscape(new KeyboardEvent('keydown', { key: 'Escape' }))).toBe(true);
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
			expect(document.activeElement).toBe(trigger);
		},
	);

	it('recreates a tab menu after dismissal and releases it when its tab leaves the strip', async () => {
		runtime.surfaces[fileSurface.id] = fileSurface;
		const initialNodes = document.body.childNodes.length;
		using resolve = vi.spyOn(tabActions, 'resolveWorkspaceWindowTabActions');
		const { rerender } = renderTitleBar(
			workspaceWindow([chatSurface.id, gitSurface.id, fileSurface.id]),
		);
		const tab = screen.getByRole('tab', { name: 'README.md' });
		await fireEvent.contextMenu(tab);
		const menu = await screen.findByRole('menu');
		expect(menu.dataset.workspaceWindowTabContextMenu).toBe(fileSurface.id);
		await fireEvent.keyDown(menu, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

		await fireEvent.contextMenu(tab);
		expect((await screen.findByRole('menu')).dataset.workspaceWindowTabContextMenu).toBe(
			fileSurface.id,
		);
		expect(resolve).toHaveBeenCalledTimes(2);
		await rerender({ workspaceWindow: workspaceWindow([chatSurface.id, gitSurface.id]) });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		expect(document.body.childNodes).toHaveLength(initialNodes + 1);
		expect(closeSurface).not.toHaveBeenCalled();
	});

	it.each([0, 1_000])('leaves untouched add menus out of the document at width %i', async (width) => {
		runtime.terminalSessions = [
			{ metadata: { terminalId: 'saved-terminal', displaySequence: 1, title: null } },
		];
		const initialNodes = document.body.childNodes.length;
		render(WorkspaceWindowAddMenu, {
			windowId: 'window-main',
			tabs: workspaceWindow([chatSurface.id]).tabs,
			measure: { naturalWidth: 100, viewportWidth: width, controlsWidth: 28 },
		});
		const trigger = await screen.findByRole('button', {
			name: width === 0 ? m.workspace_add_to_window() : m.workspace_terminal_actions(),
		});
		expect(document.body.childNodes).toHaveLength(initialNodes + 1);
		await fireEvent.click(trigger);
		expect(await screen.findByRole('menuitem', { name: m.workspace_new_terminal() })).toBeTruthy();
	});

	it('shows a draggable tab and direct controls for a one-tab window', () => {
		renderTitleBar(workspaceWindow([chatSurface.id]));

		expect(screen.getByRole('tablist')).toBeTruthy();
		expect(screen.getByRole('tab', { name: 'Chat A' }).getAttribute('draggable')).toBe('true');
		const toolbar = screen.getByRole('toolbar');
		expect(toolbar.classList.contains('relative')).toBe(true);
		expect(toolbar.classList.contains('z-50')).toBe(true);
		expect(toolbar.style.height).toBe('40px');
		expect(toolbar.classList.contains('bg-workspace-window-titlebar')).toBe(false);
		expect(toolbar.classList.contains('bg-workspace-window-titlebar-active')).toBe(true);
		expect(screen.getByRole('button', { name: m.workspace_add_to_window() })).toBeTruthy();
		expect(screen.getByRole('button', { name: m.workspace_window_actions() })).toBeTruthy();
		expect(screen.getByRole('button', { name: m.workspace_fullscreen() })).toBeTruthy();
		expect(screen.queryByRole('button', { name: m.workspace_close_window() })).toBeNull();
	});

	it.each([
		['-2 px', -2, 38, 26, 13, 11],
		['+6 px', 6, 46, 34, 17, 14],
	] as const)(
		'scales titlebar chrome at a %s adjustment',
		(_label, delta, height, controlSize, iconSize, fontSize) => {
			const { container } = renderTitleBar(
				workspaceWindow([chatSurface.id]),
				true,
				labelFor,
				delta,
			);
			expect(
				container.querySelector<HTMLElement>('[data-workspace-window-titlebar]')?.style.height,
			).toBe(`${height}px`);
			const tab = screen.getByRole('tab', { name: 'Chat A' });
			expect(tab.style.height).toBe(`${controlSize}px`);
			expect(tab.style.fontSize).toBe(`calc(${fontSize}px * var(--interface-font-scale, 1))`);
			expect(tab.querySelector('svg')?.getAttribute('height')).toBe(`${iconSize}`);
			const fullscreen = screen.getByRole('button', { name: m.workspace_fullscreen() });
			expect(fullscreen.style.height).toBe(`${controlSize}px`);
			expect(fullscreen.querySelector('svg')?.getAttribute('height')).toBe(`${iconSize}`);
			expect(screen.getByRole('button', { name: m.workspace_add_to_window() }).style.height).toBe(
				`${controlSize}px`,
			);
			expect(screen.getByRole('button', { name: m.workspace_window_actions() }).style.height).toBe(
				`${controlSize}px`,
			);
		},
	);

	it('keeps an empty Chat tab non-draggable', () => {
		runtime.surfaces = { [emptyChatSurface.id]: emptyChatSurface };
		renderTitleBar(workspaceWindow([emptyChatSurface.id]));

		expect(screen.getByRole('tab', { name: 'Chat A' }).hasAttribute('draggable')).toBe(false);
	});

	it('adds project path and chat ID rows to Chat tab tooltips', () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));

		const chatTab = screen.getByRole('tab', { name: 'Chat A' });
		expect(chatTab.textContent?.trim()).toBe('Chat A');
		expect(chatTab.getAttribute('aria-label')).toBe('Chat A');
		expect(chatTab.getAttribute('title')).toBe('Chat A\n/workspace/project-a\nchat-a');
		expect(screen.getByRole('tab', { name: 'Git' }).getAttribute('title')).toBe('Git');
	});

	it('shows the full file path on hover without expanding the tab label', () => {
		runtime.surfaces[fileSurface.id] = fileSurface;
		runtime.fileSessions[fileSurface.fileSessionId] = {
			fullPath: '/workspace/project-a/README.md',
		};
		renderTitleBar(workspaceWindow([chatSurface.id, fileSurface.id]));

		const tab = screen.getByRole('tab', { name: 'README.md' });
		expect(tab.textContent?.trim()).toBe('README.md');
		expect(tab.title).toBe('/workspace/project-a/README.md');
	});

	it('uses a window-local tablist when multiple tabs exist', () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id));

		const tablist = screen.getByRole('tablist');
		expect(tablist).toBeTruthy();
		expect(screen.getByRole('tab', { name: 'Git' }).getAttribute('aria-selected')).toBe('true');
		expect(screen.getByRole('tab', { name: 'Chat A' }).getAttribute('aria-selected')).toBe('false');
		expect(tablist.closest('header')?.getAttribute('style')).toContain('height: 40px');
	});

	it('disables text selection on window tab buttons', () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], chatSurface.id));
		expect(screen.getByRole('tab', { name: 'Chat A' }).classList.contains('select-none')).toBe(true);
		expect(screen.getByRole('tab', { name: 'Git' }).classList.contains('select-none')).toBe(true);
	});

	it('keeps hover close regions inside the managed tab interaction model', async () => {
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[fileSurface.id]: fileSurface,
			[terminalSurface.id]: terminalSurface,
		};
		const { container } = renderTitleBar(
			workspaceWindow([chatSurface.id, fileSurface.id, terminalSurface.id], chatSurface.id),
		);

		const tablist = screen.getByRole('tablist');
		const tabs = screen.getAllByRole('tab');
		const fileClose = container.querySelector<HTMLElement>(
			`[data-workspace-window-tab-close="${fileSurface.id}"]`,
		)!;
		const terminalClose = container.querySelector<HTMLElement>(
			`[data-workspace-window-tab-close="${terminalSurface.id}"]`,
		)!;
		expect(terminalClose).toBeTruthy();
		expect(tablist.querySelectorAll('button')).toHaveLength(tabs.length);
		expect(tablist.querySelector('[data-workspace-window-tab-close] button')).toBeNull();
		expect(tabs.filter((tab) => tab.getAttribute('tabindex') === '0')).toEqual([
			screen.getByRole('tab', { name: 'Chat A' }),
		]);
		expect(fileClose.className).toContain('opacity-0');
		expect(fileClose.className).toContain('pointer-events-none');
		expect(fileClose.className).toContain(
			'[@media(any-hover:hover)_and_(any-pointer:fine)]:group-hover/window-tab:pointer-events-auto',
		);
		expect(fileClose.className).toContain(
			'[@media(any-hover:hover)_and_(any-pointer:fine)]:group-hover/window-tab:opacity-100',
		);
		expect(fileClose.className).toContain('group-focus-within/window-tab:opacity-100');
		expect(fileClose.closest('[role="tab"]')).toBe(screen.getByRole('tab', { name: 'README.md' }));

		const priorFocus = document.createElement('button');
		priorFocus.textContent = 'Active surface control';
		document.body.append(priorFocus);
		try {
			priorFocus.focus();
			await fireEvent.pointerDown(fileClose);
			await fireEvent.click(fileClose);

			expect(closeSurface).toHaveBeenCalledWith(fileSurface.id);
			expect(focusSurface).not.toHaveBeenCalled();
			await waitFor(() => expect(document.activeElement).toBe(priorFocus));
			expect(noteWindowChromeFocus).not.toHaveBeenCalled();
		} finally {
			priorFocus.remove();
		}
	});

	it('preserves focus and window ownership when an inactive window close region is clicked', async () => {
		runtime.windowCount = 2;
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[fileSurface.id]: fileSurface,
		};
		const priorFocus = document.createElement('button');
		priorFocus.textContent = 'Current window control';
		document.body.append(priorFocus);
		try {
			const { container } = renderTitleBar(
				workspaceWindow([chatSurface.id, fileSurface.id], chatSurface.id),
				false,
			);
			priorFocus.focus();
			const close = container.querySelector<HTMLElement>(
				`[data-workspace-window-tab-close="${fileSurface.id}"]`,
			)!;

			await fireEvent.pointerDown(close);
			expect(noteWindowChromeFocus).not.toHaveBeenCalled();
			await fireEvent.click(close);

			expect(closeSurface).toHaveBeenCalledWith(fileSurface.id);
			await waitFor(() => expect(document.activeElement).toBe(priorFocus));
			expect(activateWindow).not.toHaveBeenCalled();
			expect(focusSurface).not.toHaveBeenCalled();
			expect(noteWindowChromeFocus).not.toHaveBeenCalled();
		} finally {
			priorFocus.remove();
		}
	});

	it('composes touch long-press context-menu and tab focus handlers', async () => {
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[fileSurface.id]: fileSurface,
		};
		renderTitleBar(workspaceWindow([chatSurface.id, fileSurface.id], chatSurface.id));
		const fileTab = screen.getByRole('tab', { name: 'README.md' });

		await fireEvent.pointerDown(fileTab, {
			pointerType: 'touch',
			pointerId: 1,
			isPrimary: true,
			clientX: 40,
			clientY: 20,
		});
		const closeItem = await screen.findByRole(
			'menuitem',
			{ name: m.workspace_close_tab() },
			{ timeout: 1_000 },
		);
		await fireEvent.pointerUp(fileTab, {
			pointerType: 'touch',
			pointerId: 1,
			isPrimary: true,
		});

		expect(closeItem).toBeTruthy();
		expect(noteWindowChromeFocus).toHaveBeenCalledWith('window-main', fileSurface.id);
	});

	it('routes a close-region context click through the tab menu', async () => {
		runtime.windowCount = 2;
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[fileSurface.id]: fileSurface,
		};
		const { container } = renderTitleBar(
			workspaceWindow([chatSurface.id, fileSurface.id], chatSurface.id),
			false,
		);
		const close = container.querySelector<HTMLElement>(
			`[data-workspace-window-tab-close="${fileSurface.id}"]`,
		)!;

		const priorFocus = document.createElement('button');
		document.body.append(priorFocus);
		try {
			priorFocus.focus();
			await fireEvent.pointerDown(close, { button: 2 });
			await fireEvent.contextMenu(close, { clientX: 40, clientY: 20 });

			expect(await screen.findByRole('menuitem', { name: m.workspace_close_tab() })).toBeTruthy();
			expect(closeSurface).not.toHaveBeenCalled();
			expect(noteWindowChromeFocus).not.toHaveBeenCalled();
			expect(document.activeElement).toBe(priorFocus);
		} finally {
			priorFocus.remove();
		}
	});

	it('restores focus when cleanup rejects after removing the closed tab', async () => {
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[terminalSurface.id]: terminalSurface,
		};
		const { container } = renderTitleBar(
			workspaceWindow([chatSurface.id, terminalSurface.id], chatSurface.id),
			false,
		);
		const priorFocus = document.createElement('button');
		priorFocus.textContent = 'Current window control';
		document.body.append(priorFocus);
		try {
			const terminalTab = screen.getByRole('tab', { name: 'Tests' });
			closeSurface.mockImplementationOnce(async () => {
				terminalTab.parentElement?.remove();
				throw new Error('network lost');
			});
			priorFocus.focus();
			terminalTab.focus();

			await fireEvent.keyDown(terminalTab, { key: 'Delete' });

			await waitFor(() => expect(terminalTab.isConnected).toBe(false));
			await waitFor(() => expect(document.activeElement).toBe(priorFocus));
			expect(notificationError).toHaveBeenCalledWith('network lost');
			expect(container.querySelector('[data-workspace-window-tab-close]')).toBeTruthy();
		} finally {
			priorFocus.remove();
		}
	});

	it('blocks pointer and Delete close actions when a surface cannot close', async () => {
		runtime.surfaceCloseBlocked = true;
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[fileSurface.id]: fileSurface,
		};
		const { container } = renderTitleBar(
			workspaceWindow([chatSurface.id, fileSurface.id], chatSurface.id),
		);

		const close = container.querySelector<HTMLElement>(
			`[data-workspace-window-tab-close="${fileSurface.id}"]`,
		)!;
		const fileTab = screen.getByRole('tab', { name: 'README.md' });
		expect(close.hasAttribute('data-disabled')).toBe(true);
		await fireEvent.click(close);
		await fireEvent.keyDown(fileTab, { key: 'Delete' });
		expect(closeSurface).not.toHaveBeenCalled();
		expect(focusSurface).not.toHaveBeenCalled();
	});

	it('replaces an inactive background Chat tab icon while that Chat is processing', () => {
		runtime.processingChatIds.add('chat-a');
		const { container } = renderTitleBar(
			workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id),
			false,
		);
		const chatTab = screen.getByRole('tab', {
			name: 'Chat A',
			description: m.chat_window_processing(),
		});
		const indicator = chatTab.querySelector('[data-slot="chat-activity-indicator"]');

		expect(indicator?.getAttribute('data-status')).toBe('working');
		expect(indicator?.querySelector('.chat-processing-spinner')).toBeTruthy();
		expect(indicator?.hasAttribute('title')).toBe(false);
		expect(chatTab.title).toContain('Chat A');
		expect(chatTab.querySelector('.lucide-message-square')).toBeNull();
		const measurementTab = container.querySelector(
			`[data-window-tab-measure-id="${chatSurface.id}"]`,
		);
		expect(measurementTab?.querySelector('[data-slot="chat-activity-indicator"]')).toBeNull();
		expect(measurementTab?.querySelector('.lucide-message-square')).toBeTruthy();
	});

	it('uses the normal Chat icon when no processing session is known', () => {
		const { container } = renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		const chatTab = screen.getByRole('tab', { name: 'Chat A' });

		expect(chatTab.querySelector('[data-slot="chat-activity-indicator"]')).toBeNull();
		expect(chatTab.querySelector('.lucide-message-square')).toBeTruthy();
		expect(container.querySelectorAll('[data-slot="chat-activity-indicator"]')).toHaveLength(0);
	});

	it('replaces the one-tab Chat icon while processing', () => {
		runtime.processingChatIds.add('chat-a');
		const { container } = renderTitleBar(workspaceWindow([chatSurface.id]));

		const chatTab = screen.getByRole('tab', { name: 'Chat A' });
		expect(chatTab.querySelector('[data-slot="chat-activity-indicator"]')).toBeTruthy();
		expect(chatTab.querySelector('.lucide-message-square')).toBeNull();
		expect(
			container.querySelector(
				`[data-window-tab-measure-id="${chatSurface.id}"] .lucide-message-square`,
			),
		).toBeTruthy();
	});

	it('leaves the sole selected tab transparent in current and inactive windows', () => {
		runtime.windowCount = 2;
		const currentRender = renderTitleBar(workspaceWindow([chatSurface.id]));
		const current = currentRender.container.querySelector('[data-workspace-window-titlebar]')!;
		expect(current.classList.contains('bg-workspace-window-titlebar-active')).toBe(true);
		expect(
			currentRender
				.getByRole('tab', { name: 'Chat A' })
				.classList.contains('bg-workspace-window-tab-selected'),
		).toBe(false);
		cleanup();

		const inactiveRender = renderTitleBar(workspaceWindow([chatSurface.id]), false);
		const inactive = inactiveRender.container.querySelector('[data-workspace-window-titlebar]')!;
		expect(inactive.classList.contains('bg-workspace-window-titlebar')).toBe(true);
		expect(inactive.classList.contains('bg-workspace-window-titlebar-active')).toBe(false);
		expect(
			inactiveRender
				.getByRole('tab', { name: 'Chat A' })
				.classList.contains('bg-workspace-window-tab-selected-inactive'),
		).toBe(false);
	});

	it('opens the sole tab menu from the trailing title-bar space and the tab', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id]));
		const tablist = screen.getByRole('tablist');
		const tab = screen.getByRole('tab', { name: 'Chat A' });
		expect(tablist.hasAttribute('disabled')).toBe(false);

		await fireEvent.contextMenu(tablist, { clientX: 300, clientY: 12 });
		const trailingSpaceMenu = await screen.findByRole('menu');
		expect(trailingSpaceMenu.getAttribute('data-workspace-window-tab-context-menu')).toBe(
			chatSurface.id,
		);
		expect(
			Array.from(
				trailingSpaceMenu.querySelectorAll<HTMLElement>('[data-workspace-window-tab-action]'),
				(item) => item.dataset.workspaceWindowTabAction,
			),
		).toEqual(localTabActionOrder);

		await fireEvent.keyDown(document, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		await waitFor(() => expect(document.activeElement).toBe(tab));

		await fireEvent.contextMenu(tab);
		await screen.findByRole('menuitem', { name: m.workspace_close_tab() });
		expect(
			document.querySelectorAll(`[data-workspace-window-tab-context-menu="${chatSurface.id}"]`),
		).toHaveLength(1);
	});

	it('restores selected-tab focus across sole and multi-tab layouts', async () => {
		const dnd = new WorkspaceWindowDndController(
			createWorkspaceLayoutStore(),
			resolveUnmeasuredWorkspaceSplit,
		);
		const rendered = render(WorkspaceWindowTitleBar, {
			workspaceWindow: workspaceWindow([chatSurface.id]),
			labelFor,
			dnd,
			isCurrent: true,
			titlebarMetrics: DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		});
		const soleChatTab = screen.getByRole('tab', { name: 'Chat A' });
		soleChatTab.focus();

		await rendered.rerender({
			workspaceWindow: workspaceWindow([chatSurface.id, gitSurface.id]),
			labelFor,
			dnd,
			isCurrent: true,
			titlebarMetrics: DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		});
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'Chat A' })),
		);
		expect(document.activeElement).not.toBe(soleChatTab);

		const gitTab = screen.getByRole('tab', { name: 'Git' });
		gitTab.focus();
		await rendered.rerender({
			workspaceWindow: workspaceWindow([gitSurface.id]),
			labelFor,
			dnd,
			isCurrent: true,
			titlebarMetrics: DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		});
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'Git' })),
		);
		expect(document.activeElement).not.toBe(gitTab);
	});

	it('keeps multi-tab trailing title-bar space outside tab context menus', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));

		await fireEvent.contextMenu(screen.getByRole('tablist'));
		expect(screen.queryByRole('menu')).toBeNull();

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		expect(await screen.findByRole('menu')).toBeTruthy();
	});

	it.each([{ order: [chatSurface.id] }, { order: [chatSurface.id, gitSurface.id] }])(
		'never refocuses an old control on a repeated context menu ($order)',
		async ({ order }) => {
			const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
			runtime.transientLayers = layers;
			renderTitleBar(workspaceWindow(order));
			const tab = screen.getByRole('tab', { name: 'Chat A' });
			const other = screen.getByRole('button', { name: m.workspace_fullscreen() });
			async function openAndEscape(): Promise<void> {
				await fireEvent.contextMenu(tab);
				(await screen.findByRole('menuitem', { name: m.workspace_close_tab() })).focus();
				expect(layers.handleEscape(new KeyboardEvent('keydown', { key: 'Escape' }))).toBe(true);
				await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
			}
			other.focus();
			await openAndEscape();
			tab.focus();
			const staleFocus = vi.fn();
			other.addEventListener('focus', staleFocus);
			await openAndEscape();
			expect(staleFocus).not.toHaveBeenCalled();
			expect(document.activeElement).toBe(tab);
		},
	);

	it('keeps a sole terminal launcher outside tab context menus', async () => {
		runtime.surfaces = { [terminalLauncherSurface.id]: terminalLauncherSurface };
		renderTitleBar(workspaceWindow([terminalLauncherSurface.id]));

		await fireEvent.contextMenu(screen.getByRole('tablist'));
		await fireEvent.contextMenu(screen.getByRole('tab'));

		expect(screen.queryByRole('menu')).toBeNull();
	});

	it('opens the sole tab menu from a touch long-press on trailing title-bar space', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id]));
		const tablist = screen.getByRole('tablist');

		await fireEvent.pointerDown(tablist, {
			pointerType: 'touch',
			pointerId: 1,
			isPrimary: true,
			clientX: 300,
			clientY: 12,
		});
		const closeItem = await screen.findByRole(
			'menuitem',
			{ name: m.workspace_close_tab() },
			{ timeout: 1_000 },
		);
		await fireEvent.pointerUp(tablist, {
			pointerType: 'touch',
			pointerId: 1,
			isPrimary: true,
		});

		expect(closeItem).toBeTruthy();
	});

	it('activates the surface from inactive window chrome without hijacking controls', async () => {
		const rendered = renderTitleBar(workspaceWindow([chatSurface.id]), false);
		const toolbar = rendered.getByRole('toolbar');

		await fireEvent.pointerDown(toolbar);
		expect(activateWindow).toHaveBeenCalledWith('window-main');
		expect(noteWindowChromeFocus).not.toHaveBeenCalled();

		activateWindow.mockClear();
		await fireEvent.pointerDown(
			rendered.getByRole('button', { name: m.workspace_add_to_window() }),
		);
		expect(activateWindow).not.toHaveBeenCalled();
		expect(noteWindowChromeFocus).toHaveBeenCalledWith('window-main', chatSurface.id);
	});

	it('uses current and inactive selected-tab tokens when a window has multiple tabs', () => {
		runtime.windowCount = 2;
		const currentRender = renderTitleBar(
			workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id),
		);
		expect(
			currentRender
				.getByRole('tab', { name: 'Git' })
				.classList.contains('bg-workspace-window-tab-selected'),
		).toBe(true);
		cleanup();

		const inactiveRender = renderTitleBar(
			workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id),
			false,
		);
		expect(
			inactiveRender
				.getByRole('tab', { name: 'Git' })
				.classList.contains('bg-workspace-window-tab-selected-inactive'),
		).toBe(true);
	});

	it('keeps the fullscreen title bar muted', () => {
		runtime.windowCount = 2;
		runtime.fullscreenWindowId = 'window-main';
		const toolbar = renderTitleBar(workspaceWindow([chatSurface.id])).container.querySelector(
			'[data-workspace-window-titlebar]',
		)!;

		expect(toolbar.classList.contains('bg-workspace-window-titlebar')).toBe(true);
		expect(toolbar.classList.contains('bg-workspace-window-titlebar-active')).toBe(false);
	});

	it('describes the final Chat view close block', () => {
		runtime.windowCount = 2;
		const close = renderTitleBar(workspaceWindow([chatSurface.id])).getByRole('button', {
			name: m.workspace_close_window(),
		});

		expect(close.title).toBe(m.workspace_close_window_final_chat_disabled());
	});

	it('describes a transient close block when another Chat view remains', () => {
		runtime.windowCount = 2;
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[gitSurface.id]: gitSurface,
			[otherChatSurface.id]: otherChatSurface,
		};
		runtime.desktopRoot = {
			type: 'partition',
			id: 'partition-root',
			direction: 'horizontal',
			ratio: 0.5,
			children: [
				workspaceWindow([chatSurface.id]),
				{
					type: 'window',
					id: 'window-two',
					tabs: {
						order: [otherChatSurface.id],
						activeId: otherChatSurface.id,
						mru: [otherChatSurface.id],
					},
				},
			],
		};

		const close = renderTitleBar(workspaceWindow([chatSurface.id])).getByRole('button', {
			name: m.workspace_close_window(),
		});

		expect(close.title).toBe(m.workspace_close_window_unavailable());
	});

	it('targets reversible fullscreen and close at the exact window', async () => {
		runtime.windowCount = 2;
		runtime.closeBlocked = false;
		renderTitleBar(workspaceWindow([chatSurface.id]));

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_fullscreen() }));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_close_window() }));

		expect(toggleWindowFullscreen).toHaveBeenCalledWith('window-main');
		expect(closeWindow).toHaveBeenCalledWith('window-main');
	});

	it('dispatches the exact window when exiting fullscreen', async () => {
		runtime.fullscreenWindowId = 'window-main';
		renderTitleBar(workspaceWindow([chatSurface.id]));

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_exit_fullscreen() }));

		expect(toggleWindowFullscreen).toHaveBeenCalledWith('window-main');
	});

	it('opens plus-menu views as tabs in that window', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id]));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.workspace_git_views() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Open History' }));

		expect(openSingletonAsTab).toHaveBeenCalledWith('git-history', 'window-main');
	});

	it.each(viewGroups.flatMap((group) => group.members.map((member) => ({ group, member }))))(
		'opens $member.kind through its view group in both titlebar layouts',
		async ({ group, member }) => {
			const executor = workspaceWindow([chatSurface.id]);
			const rendered = render(WorkspaceWindowAddMenu, {
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
			});
			await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));
			expect(screen.queryByRole('menuitem', { name: member.label() })).toBeNull();
			const submenuTrigger = screen.getByRole('menuitem', { name: group.label() });
			submenuTrigger.focus();
			await fireEvent.keyDown(submenuTrigger, { key: 'ArrowRight' });
			await fireEvent.click(await screen.findByRole('menuitem', { name: member.label() }));
			expect(openSingletonAsTab).toHaveBeenLastCalledWith(member.kind, 'window-main');

			await rendered.rerender({
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
			});
			const inlineTrigger = await screen.findByRole('button', { name: group.label() });
			expect(screen.queryByRole('button', { name: member.label() })).toBeNull();
			await fireEvent.click(inlineTrigger);
			expect(screen.getAllByRole('menuitem').map((item) => item.textContent?.trim())).toEqual(
				group.members.map((candidate) => candidate.label()),
			);
			await fireEvent.click(screen.getByRole('menuitem', { name: member.label() }));
			expect(openSingletonAsTab).toHaveBeenCalledTimes(2);
			expect(openSingletonAsTab).toHaveBeenLastCalledWith(member.kind, 'window-main');
		},
	);

	it.each([0, 1_000])(
		'uses matching Lucide styling for the GitHub group at width %i',
		async (width) => {
			const executor = workspaceWindow([chatSurface.id]);
			render(WorkspaceWindowAddMenu, {
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 100, viewportWidth: width, controlsWidth: 28 },
			});
			if (width === 0) {
				await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));
			}
			const role = width === 0 ? 'menuitem' : 'button';
			const github = (
				await screen.findByRole(role, { name: m.workspace_github_views() })
			).querySelector('svg.lucide-github');
			const git = screen.getByRole(role, { name: m.workspace_git_views() }).querySelector('svg');
			expect(github).not.toBeNull();
			for (const attribute of [
				'viewBox',
				'width',
				'height',
				'fill',
				'stroke',
				'stroke-width',
				'stroke-linecap',
				'stroke-linejoin',
				'aria-hidden',
			]) {
				expect(github?.getAttribute(attribute)).toBe(git?.getAttribute(attribute));
			}
			expect(github?.querySelectorAll('path')).toHaveLength(2);
		},
	);

	it.each(viewGroups)(
		'omits existing members and removes an empty group: $label',
		async ({ label, members }) => {
			const executor = workspaceWindow([chatSurface.id]);
			const rendered = render(WorkspaceWindowAddMenu, {
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
			});
			for (let count = 0; count < members.length; count += 1) {
				await fireEvent.click(await screen.findByRole('button', { name: label() }));
				expect(screen.getAllByRole('menuitem').map((item) => item.textContent?.trim())).toEqual(
					members.slice(count).map((member) => member.label()),
				);
				await fireEvent.keyDown(screen.getAllByRole('menuitem')[0], { key: 'Escape' });
				const nextWindow = workspaceWindow([
					chatSurface.id,
					...members.slice(0, count + 1).map((member) => `singleton:${member.kind}`),
				]);
				await rendered.rerender({
					windowId: executor.id,
					tabs: nextWindow.tabs,
					measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
				});
			}
			expect(screen.queryByRole('button', { name: label() })).toBeNull();
		},
	);

	it('offers every portable view exactly once across inline groups and direct controls', async () => {
		const executor = workspaceWindow([chatSurface.id]);
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});
		const offered = Array.from(
			rendered.container.querySelectorAll<HTMLElement>(
				'[data-workspace-window-add-action^="singleton:"]',
			),
			(element) => element.dataset.workspaceWindowAddAction,
		);
		for (const group of viewGroups) {
			await fireEvent.click(screen.getByRole('button', { name: group.label() }));
			const items = screen.getAllByRole('menuitem');
			offered.push(...items.map((item) => item.dataset.workspaceWindowAddAction));
			await fireEvent.keyDown(items[0], { key: 'Escape' });
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		}
		expect(offered.sort()).toEqual(
			PORTABLE_SINGLETON_KINDS.map((kind) => `singleton:${kind}`).sort(),
		);
	});

	it.each([
		{ group: m.workspace_git_views, item: () => 'Open History', viewportWidth: 230 },
		{ group: m.workspace_chat_views, item: m.workspace_open_chat_canvas, viewportWidth: 350 },
	])(
		'closes a promoted group while other actions remain in overflow: $group',
		async ({ group, item, viewportWidth }) => {
			const executor = workspaceWindow([chatSurface.id]);
			const props = { windowId: executor.id, tabs: executor.tabs };
			const rendered = render(WorkspaceWindowAddMenu, {
				...props,
				measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
			});
			await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));
			await fireEvent.click(screen.getByRole('menuitem', { name: group() }));
			screen.getByRole('menuitem', { name: item() }).focus();
			await rendered.rerender({ ...props, measure: { naturalWidth: 200, viewportWidth, controlsWidth: 28 } });
			await waitFor(() =>
				expect(document.activeElement).toBe(screen.getByRole('button', { name: group() })),
			);
			expect(screen.getByRole('button', { name: m.workspace_add_to_window() })).toBeTruthy();
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
		},
	);

	it('reserves overflow when a browser host appears before remeasurement', async () => {
		const owner = workspaceWindow([chatSurface.id]);
		const props = {
			windowId: owner.id,
			tabs: owner.tabs,
			measure: { naturalWidth: 200, viewportWidth: 420, controlsWidth: 28 },
		};
		const rendered = render(WorkspaceWindowAddMenu, props);
		const measure = { naturalWidth: 200, viewportWidth: 210, controlsWidth: 208 };
		await rendered.rerender({ ...props, measure });
		const inline = () => rendered.container.querySelectorAll('[data-workspace-window-add-inline]');
		expect(inline()).toHaveLength(7);
		browserHosts.current = [{ id: 'local', label: 'Local', available: true, full: false }];
		expect(rendered.component.controlsWidth()).toBe(208);
		await tick();
		expect(inline()).toHaveLength(6);
		expect(screen.getAllByRole('button', { name: m.workspace_add_to_window() })).toHaveLength(1);
	});

	it('prices larger controls against the sampled width of the smaller controls', async () => {
		browserHosts.current = [{ id: 'local', label: 'Local', available: true, full: false }];
		const owner = workspaceWindow([chatSurface.id]);
		const props = {
			windowId: owner.id,
			tabs: owner.tabs,
			titlebarMetrics: workspaceWindowTitlebarMetrics(0),
			measure: { naturalWidth: 200, viewportWidth: 381, controlsWidth: 28 },
		};
		const rendered = render(WorkspaceWindowAddMenu, props);
		const measure = { naturalWidth: 200, viewportWidth: 201, controlsWidth: 208 };
		await rendered.rerender({ ...props, measure });
		const inline = () => rendered.container.querySelectorAll('[data-workspace-window-add-inline]');
		expect(inline()).toHaveLength(6);
		const trigger = screen.getByRole('button', { name: m.workspace_add_to_window() });
		await rendered.rerender({
			...props,
			measure,
			titlebarMetrics: workspaceWindowTitlebarMetrics(6),
		});
		expect(inline()).toHaveLength(4);
		expect(screen.getByRole('button', { name: m.workspace_add_to_window() })).toBe(trigger);
	});

	it('publishes the controls width sampled before a host promotion in the next frame', async () => {
		const restore = installResizeObserverHarness();
		const rendered = renderTitleBar(workspaceWindow([chatSurface.id]));
		const inline = () => rendered.container.querySelectorAll('[data-workspace-window-add-inline]');
		const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		try {
			measureTabRail(rendered.container, 600);
			await waitFor(() => expect(inline()).toHaveLength(7));
			measureTabRail(rendered.container, 189);
			await frame();
			await tick();
			expect(inline()).toHaveLength(7);
			browserHosts.current = [{ id: 'local', label: 'Local', available: true, full: false }];
			await tick();
			expect(inline()).toHaveLength(8);
			await frame();
			await tick();
			expect(inline()).toHaveLength(6);
			expect(screen.getAllByRole('button', { name: m.workspace_add_to_window() })).toHaveLength(1);
		} finally {
			rendered.unmount();
			restore();
		}
	});

	it.each([0, 6])('keeps one overflow trigger across a tabs refresh at +%i', async (delta) => {
		browserHosts.current = [{ id: 'local', label: 'Local', available: true, full: false }];
		const titlebarMetrics = workspaceWindowTitlebarMetrics(delta);
		const owner = workspaceWindow([chatSurface.id]);
		const props = {
			windowId: owner.id,
			tabs: owner.tabs,
			titlebarMetrics,
			measure: {
				naturalWidth: 200,
				viewportWidth: 100,
				controlsWidth: titlebarMetrics.controlSizePx,
			},
		};
		const rendered = render(WorkspaceWindowAddMenu, props);
		const add = { name: m.workspace_add_to_window() };
		const trigger = screen.getByRole('button', add);
		await fireEvent.click(trigger);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.workspace_chat_views() }));
		(await screen.findByRole('menuitem', { name: m.workspace_open_chat_canvas() })).focus();
		const measure = {
			naturalWidth: 200,
			controlsWidth: titlebarMetrics.controlSizePx,
			viewportWidth: 201 + 6 * (titlebarMetrics.controlSizePx + 2),
		};
		await rendered.rerender({ ...props, measure });
		const chat = screen.getByRole('button', { name: m.workspace_chat_views() });
		await waitFor(() => expect(document.activeElement).toBe(chat));
		expect(screen.getByRole('button', add)).toBe(trigger);
		await rendered.rerender({ ...props, measure, tabs: workspaceWindow([chatSurface.id]).tabs });
		expect(screen.queryAllByRole('button', add)).toHaveLength(1);
		expect(screen.getByRole('button', add)).toBe(trigger);
		expect(document.activeElement).toBe(chat);
	});

	it.each(viewGroups)(
		'restores view-group focus when its open submenu moves between layouts',
		async ({ label, members }) => {
			const first = members[0].label();
			const last = members[members.length - 1].label();
			const executor = workspaceWindow([chatSurface.id]);
			const rendered = render(WorkspaceWindowAddMenu, {
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
			});
			await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));
			await fireEvent.click(screen.getByRole('menuitem', { name: label() }));
			const firstItem = await screen.findByRole('menuitem', {
				name: first,
			});
			firstItem.focus();
			await rendered.rerender({
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
			});
			await waitFor(() =>
				expect(document.activeElement).toBe(screen.getByRole('button', { name: label() })),
			);
			expect(screen.queryByRole('menuitem', { name: first })).toBeNull();

			await fireEvent.click(screen.getByRole('button', { name: label() }));
			screen.getByRole('menuitem', { name: last }).focus();
			await rendered.rerender({
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
			});
			await waitFor(() =>
				expect(document.activeElement).toBe(
					screen.getByRole('button', { name: m.workspace_add_to_window() }),
				),
			);
			expect(screen.queryByRole('menuitem', { name: last })).toBeNull();
		},
	);

	it.each(['chat views', 'saved terminals'] as const)(
		'keeps %s layout focus ahead of an external pre-open target',
		async (kind) => {
			runtime.terminalSessions = [
				{ metadata: { terminalId: 'terminal-seven', displaySequence: 7, title: 'Build logs' } },
			];
			const triggerName =
				kind === 'chat views' ? m.workspace_chat_views() : m.workspace_terminal_actions();
			const itemName = kind === 'chat views' ? m.workspace_open_chat_canvas() : 'Build logs';
			const priorFocus = document.createElement('button');
			priorFocus.textContent = 'Active surface control';
			document.body.append(priorFocus);
			try {
				priorFocus.focus();
				const executor = workspaceWindow([chatSurface.id]);
				const props = { windowId: executor.id, tabs: executor.tabs };
				const rendered = render(WorkspaceWindowAddMenu, {
					...props,
					measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
				});
				await fireEvent.click(await screen.findByRole('button', { name: triggerName }));
				const item = await screen.findByRole('menuitem', { name: itemName });
				item.focus();
				await rendered.rerender({
					...props,
					measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
				});
				await waitFor(() =>
					expect(document.activeElement).toBe(
						screen.getByRole('button', { name: m.workspace_add_to_window() }),
					),
				);
				expect(item.isConnected).toBe(false);

				await rendered.rerender({
					...props,
					measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
				});
				const trigger = await screen.findByRole('button', { name: triggerName });
				trigger.focus();
				await fireEvent.click(trigger);
				const reopenedItem = await screen.findByRole('menuitem', { name: itemName });
				reopenedItem.focus();
				await fireEvent.keyDown(reopenedItem, { key: 'Escape' });
				await waitFor(() => expect(document.activeElement).toBe(trigger));
			} finally {
				priorFocus.remove();
			}
		},
	);

	it.each(['git', 'chat', 'github', 'terminals', 'overflow'] as const)(
		'returns registry Escape focus to the %s trigger created during resize',
		async (kind) => {
			const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
			runtime.transientLayers = layers;
			runtime.terminalSessions = [
				{ metadata: { terminalId: 'terminal-seven', displaySequence: 7, title: 'Build logs' } },
			];
			const external = document.createElement('button');
			document.body.append(external);
			try {
				external.focus();
				const executor = workspaceWindow([chatSurface.id]);
				const props = { windowId: executor.id, tabs: executor.tabs };
				const narrow = { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 };
				const wide = { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 };
				const rendered = render(WorkspaceWindowAddMenu, {
					...props,
					measure: kind === 'overflow' ? wide : narrow,
				});
				await rendered.rerender({ ...props, measure: kind === 'overflow' ? narrow : wide });
				expect(document.activeElement).toBe(external);
				const label = {
					git: m.workspace_git_views(),
					chat: m.workspace_chat_views(),
					github: m.workspace_github_views(),
					terminals: m.workspace_terminal_actions(),
					overflow: m.workspace_add_to_window(),
				}[kind];
				const trigger = screen.getByRole('button', { name: label });
				trigger.focus();
				await fireEvent.click(trigger);
				screen.getAllByRole('menuitem')[0].focus();
				expect(layers.handleEscape(new KeyboardEvent('keydown', { key: 'Escape' }))).toBe(true);
				await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
				await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
				expect(document.activeElement).toBe(trigger);
			} finally {
				external.remove();
			}
		},
	);

	it('keeps tab titles full while moving add actions in and out of the toolbar', async () => {
		const restoreResizeObserver = installResizeObserverHarness();
		const rendered = renderTitleBar(workspaceWindow([chatSurface.id]));
		const tabViewport = rendered.container.querySelector<HTMLElement>(
			'[data-workspace-window-tabs="window-main"]',
		)!;
		const measurementTab = rendered.container.querySelector<HTMLElement>(
			`[data-window-tab-measure-id="${chatSurface.id}"]`,
		)!;
		let viewportWidth = 190;
		Object.defineProperty(tabViewport, 'clientWidth', {
			configurable: true,
			get: () => viewportWidth,
		});
		measurementTab.getBoundingClientRect = () => ({ width: 100 }) as DOMRect;

		try {
			ResizeObserverHarness.emit(tabViewport, viewportWidth);
			await waitFor(() =>
				expect(
					rendered.container.querySelectorAll('[data-workspace-window-add-inline]'),
				).toHaveLength(3),
			);
			expect(tabViewport.dataset.workspaceTabLabelMode).toBe('full');

			viewportWidth = 10;
			ResizeObserverHarness.emit(tabViewport, viewportWidth);
			await waitFor(() =>
				expect(
					rendered.container.querySelectorAll('[data-workspace-window-add-inline]'),
				).toHaveLength(0),
			);
			expect(tabViewport.dataset.workspaceTabLabelMode).not.toBe('full');

			viewportWidth = 160;
			ResizeObserverHarness.emit(tabViewport, viewportWidth);
			await waitFor(() =>
				expect(
					rendered.container.querySelectorAll('[data-workspace-window-add-inline]'),
				).toHaveLength(2),
			);
			expect(tabViewport.dataset.workspaceTabLabelMode).toBe('full');
		} finally {
			rendered.unmount();
			restoreResizeObserver();
		}
	});

	it.each([
		[true, 0],
		[false, 0],
		[true, 6],
		[false, -2],
	])('retains the selected Chat title with current=%s and size=%s', async (isCurrent, delta) => {
		runtime.surfaces[fileSurface.id] = fileSurface;
		const restore = installResizeObserverHarness();
		const rendered = renderTitleBar(
			workspaceWindow([chatSurface.id, gitSurface.id, fileSurface.id]),
			isCurrent,
			labelFor,
			delta,
		);
		try {
			const rail = measureTabRail(rendered.container, 176);
			const chatTab = screen.getByRole('tab', { name: 'Chat A' });
			await waitFor(() => expect(rail.dataset.workspaceTabLabelMode).toBe('active-title'));
			expect(chatTab.dataset.workspaceTabLabelMode).toBe('truncated');
			expect(chatTab.querySelector('span.truncate')?.textContent).toBe('Chat A');
			expect(screen.getByRole('tab', { name: 'Git' }).dataset.workspaceTabLabelMode).toBe(
				'icon-only',
			);
			expect(screen.getByRole('tab', { name: 'README.md' }).dataset.workspaceTabLabelMode).toBe(
				'icon-only',
			);
			expect(rendered.container.querySelectorAll('[data-workspace-window-tab-close]')).toHaveLength(
				1,
			);
			expect(rendered.container.querySelectorAll('[data-window-tab-measure-id]')).toHaveLength(3);
			expect(rendered.container.querySelector('[data-window-tab-measure-id] .sr-only')).toBeNull();
			expect(
				rendered.container.querySelectorAll('[data-workspace-window-add-inline]'),
			).toHaveLength(0);

			measureTabRail(rendered.container, 94);
			await waitFor(() => expect(screen.getAllByRole('tab')).toHaveLength(1));
			expect(screen.getByRole('tab', { name: 'Chat A' })).toBe(chatTab);
			await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
			expect(await screen.findByRole('menuitem', { name: 'Git' })).toBeTruthy();
			expect(screen.getByRole('menuitem', { name: 'README.md' })).toBeTruthy();
			await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });

			measureTabRail(rendered.container, 300);
			await waitFor(() => expect(rail.dataset.workspaceTabLabelMode).toBe('truncated'));
			expect(screen.getAllByRole('tab')).toHaveLength(3);
			measureTabRail(rendered.container, 700);
			await waitFor(() => expect(rail.dataset.workspaceTabLabelMode).toBe('full'));
		} finally {
			rendered.unmount();
			restore();
		}
	});

	it('recomputes title priority on tab selection without remounting or waiting for resize', async () => {
		const restore = installResizeObserverHarness();
		const order = [chatSurface.id, gitSurface.id];
		const rendered = renderTitleBar(workspaceWindow(order));
		try {
			const rail = measureTabRail(rendered.container, 120);
			const chatTab = screen.getByRole('tab', { name: 'Chat A' });
			await waitFor(() => expect(rail.dataset.workspaceTabLabelMode).toBe('active-title'));
			await rendered.rerender({ workspaceWindow: workspaceWindow(order, gitSurface.id) });
			await waitFor(() => expect(rail.dataset.workspaceTabLabelMode).toBe('icon-only'));
			expect(screen.getByRole('tab', { name: 'Chat A' })).toBe(chatTab);
			await rendered.rerender({ workspaceWindow: workspaceWindow(order) });
			await waitFor(() => expect(chatTab.dataset.workspaceTabLabelMode).toBe('truncated'));
			expect(screen.getByRole('tab', { name: 'Chat A' })).toBe(chatTab);
		} finally {
			rendered.unmount();
			restore();
		}
	});

	it('lays out tabs before first paint and measures resizes in the next animation frame', async () => {
		const restore = installResizeObserverHarness();
		const rendered = renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		const tabViewport = rendered.container.querySelector<HTMLElement>(
			'[data-workspace-window-tabs="window-main"]',
		)!;
		let viewportWidth = 120;
		let layoutReads = 0;
		Object.defineProperty(tabViewport, 'clientWidth', {
			configurable: true,
			get: () => {
				layoutReads += 1;
				return viewportWidth;
			},
		});
		for (const tab of rendered.container.querySelectorAll<HTMLElement>(
			'[data-window-tab-measure-id]',
		)) {
			tab.getBoundingClientRect = () => {
				layoutReads += 1;
				return DOMRect.fromRect({ width: 160 });
			};
		}
		const animationFrame = () =>
			new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		try {
			await tick();
			expect(tabViewport.dataset.workspaceTabLabelMode).toBe('active-title');
			expect(screen.getAllByRole('tab')).toHaveLength(2);

			const readsBeforeResize = layoutReads;
			viewportWidth = 88;
			ResizeObserverHarness.emit(tabViewport, viewportWidth);
			ResizeObserverHarness.emit(tabViewport, viewportWidth);
			expect(layoutReads).toBe(readsBeforeResize);
			expect(screen.getAllByRole('tab')).toHaveLength(2);
			await animationFrame();
			await tick();
			expect(layoutReads).toBe(readsBeforeResize + 3);
			expect(screen.getAllByRole('tab')).toHaveLength(1);
			expect(screen.getByRole('tab', { name: 'Chat A' })).toBeTruthy();

			viewportWidth = 700;
			ResizeObserverHarness.emit(tabViewport, viewportWidth);
			await animationFrame();
			await tick();
			expect(tabViewport.dataset.workspaceTabLabelMode).toBe('full');
			expect(screen.getAllByRole('tab')).toHaveLength(2);

			const readsBeforeUnmount = layoutReads;
			ResizeObserverHarness.emit(tabViewport, 88);
			rendered.unmount();
			await animationFrame();
			expect(layoutReads).toBe(readsBeforeUnmount);
		} finally {
			restore();
		}
	});

	it('restores focus to the selected Chat when the focused icon overflows', async () => {
		const restore = installResizeObserverHarness();
		const rendered = renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		try {
			const rail = measureTabRail(rendered.container, 120);
			await waitFor(() => expect(rail.dataset.workspaceTabLabelMode).toBe('active-title'));
			screen.getByRole('tab', { name: 'Git' }).focus();
			measureTabRail(rendered.container, 88);
			await waitFor(() =>
				expect(document.activeElement).toBe(screen.getByRole('tab', { name: 'Chat A' })),
			);
			expect(screen.queryByRole('tab', { name: 'Git' })).toBeNull();
		} finally {
			rendered.unmount();
			restore();
		}
	});

	it('keeps the tab width observer when a roster update leaves the labels unchanged', async () => {
		const restore = installResizeObserverHarness();
		const record = fromStore(writable({ title: 'Chat A', working: true }));
		const { container, rerender, unmount } = renderTitleBar(
			workspaceWindow([chatSurface.id]),
			true,
			() => record.current.title,
		);
		const measuredTab = () => container.querySelector<HTMLElement>('[data-window-tab-measure-id]')!;
		const observerFor = (element: Element) =>
			ResizeObserverHarness.instances.find((observer) => observer.observed.has(element));
		try {
			const tab = measuredTab();
			const initial = observerFor(tab);
			expect(initial).toBeDefined();
			await tick();
			const read = vi.spyOn(tab, 'getBoundingClientRect');
			record.current = { title: 'Chat A', working: false };
			await tick();
			expect(observerFor(tab)).toBe(initial);
			expect(read).not.toHaveBeenCalled();

			ResizeObserverHarness.emit(tab, 160);
			expect(read).not.toHaveBeenCalled();
			await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
			expect(read).toHaveBeenCalled();
			read.mockClear();
			record.current = { title: 'Renamed Chat', working: false };
			await tick();
			expect(tab.textContent).toContain('Renamed Chat');
			expect(read).toHaveBeenCalled();

			await rerender({ workspaceWindow: workspaceWindow([gitSurface.id]) });
			const replacement = measuredTab();
			expect(replacement).not.toBe(tab);
			expect(replacement.textContent).toContain('Renamed Chat');
			expect(observerFor(replacement)).toBeDefined();
			expect(observerFor(tab)).toBeUndefined();
		} finally {
			unmount();
			restore();
		}
	});

	it('keeps the terminal actions menu open while a tab label changes', async () => {
		runtime.terminalSessions = [
			{ metadata: { terminalId: 'terminal-seven', displaySequence: 7, title: 'Build logs' } },
		];
		const restoreResizeObserver = installResizeObserverHarness();
		const executor = workspaceWindow([chatSurface.id]);
		const dnd = new WorkspaceWindowDndController(
			createWorkspaceLayoutStore(),
			resolveUnmeasuredWorkspaceSplit,
		);
		const rendered = render(WorkspaceWindowTitleBar, {
			workspaceWindow: executor,
			labelFor,
			dnd,
			isCurrent: true,
			titlebarMetrics: DEFAULT_WORKSPACE_WINDOW_TITLEBAR_METRICS,
		});
		const tabViewport = rendered.container.querySelector<HTMLElement>(
			'[data-workspace-window-tabs="window-main"]',
		)!;
		const measurementTab = rendered.container.querySelector<HTMLElement>(
			`[data-window-tab-measure-id="${chatSurface.id}"]`,
		)!;
		Object.defineProperty(tabViewport, 'clientWidth', {
			configurable: true,
			value: 1_000,
		});
		measurementTab.getBoundingClientRect = () => ({ width: 100 }) as DOMRect;

		try {
			ResizeObserverHarness.emit(tabViewport, 1_000);
			const terminalTrigger = await screen.findByRole('button', {
				name: m.workspace_terminal_actions(),
			});
			await fireEvent.click(terminalTrigger);
			await screen.findByRole('menuitem', { name: m.workspace_new_terminal() });

			await rendered.rerender({
				workspaceWindow: executor,
				labelFor: () => 'Renamed Chat',
				dnd,
				isCurrent: true,
			});

			await screen.findByRole('tab', { name: 'Renamed Chat' });
			expect(screen.getByRole('button', { name: m.workspace_terminal_actions() })).toBe(
				terminalTrigger,
			);
			expect(terminalTrigger.getAttribute('aria-expanded')).toBe('true');
			expect(screen.getByRole('menuitem', { name: m.workspace_new_terminal() })).toBeTruthy();
		} finally {
			rendered.unmount();
			restoreResizeObserver();
		}
	});

	it('moves an ordered action prefix inline without duplicating menu actions', async () => {
		const executor = workspaceWindow([chatSurface.id]);
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 318, controlsWidth: 28 },
		});
		const expectedLabels = [
			m.workspace_git_views(),
			m.workspace_open_surface({ surface: m.workspace_surface_files() }),
			m.workspace_open_surface({ surface: m.tickets_title() }),
			m.workspace_open_surface({ surface: m.workspace_surface_usage() }),
			m.workspace_chat_views(),
			m.workspace_github_views(),
			m.workspace_new_terminal(),
		];

		await waitFor(() =>
			expect(
				Array.from(
					rendered.container.querySelectorAll<HTMLElement>('[data-workspace-window-add-inline]'),
					(button) => button.getAttribute('aria-label'),
				),
			).toEqual(expectedLabels.slice(0, 3)),
		);

		await fireEvent.click(screen.getByRole('button', { name: expectedLabels[1] }));
		expect(openSingletonAsTab).toHaveBeenCalledWith('files', 'window-main');

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));
		const menu = document.querySelector<HTMLElement>(
			'[data-workspace-window-add-menu="window-main"]',
		)!;
		expect(
			within(menu)
				.getAllByRole('menuitem')
				.map((item) => item.textContent?.trim()),
		).toEqual(expectedLabels.slice(3));
		for (const label of expectedLabels.slice(0, 3)) {
			expect(within(menu).queryByRole('menuitem', { name: label })).toBeNull();
		}
	});

	it('hides the plus menu when every eligible action fits inline', async () => {
		const executor = workspaceWindow([chatSurface.id]);
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});

		await waitFor(() =>
			expect(
				rendered.container.querySelectorAll('[data-workspace-window-add-inline]'),
			).toHaveLength(7),
		);
		expect(screen.queryByRole('button', { name: m.workspace_add_to_window() })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_new_terminal() }));
		expect(createTerminal).toHaveBeenCalledWith(
			'window-main',
			'workspace-window:window-main',
			undefined,
		);
	});

	it('keeps a busy inline terminal action focused while creation is pending', async () => {
		let resolveTerminalCreation!: (terminalId: string) => void;
		createTerminal.mockImplementationOnce(
			() =>
				new Promise<string>((resolve) => {
					resolveTerminalCreation = resolve;
				}),
		);
		const executor = workspaceWindow([chatSurface.id]);
		render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});
		const terminalAction = await screen.findByRole('button', {
			name: m.workspace_new_terminal(),
		});
		terminalAction.focus();

		await fireEvent.click(terminalAction);

		await waitFor(() => expect(terminalAction.getAttribute('aria-disabled')).toBe('true'));
		expect(terminalAction.hasAttribute('disabled')).toBe(false);
		expect(document.activeElement).toBe(terminalAction);
		resolveTerminalCreation('terminal-created');
		await waitFor(() => expect(terminalAction.hasAttribute('aria-disabled')).toBe(false));
	});

	it('restores focus when adaptive add controls move between the toolbar and menu', async () => {
		const executor = workspaceWindow([chatSurface.id]);
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
		});
		const addLabel = m.workspace_add_to_window();
		const firstActionLabel = m.workspace_git_views();
		const trigger = screen.getByRole('button', { name: addLabel });

		trigger.focus();
		await rendered.rerender({
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByRole('button', { name: firstActionLabel })),
		);

		const inlineAction = screen.getByRole('button', { name: firstActionLabel });
		inlineAction.focus();
		await rendered.rerender({
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
		});
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByRole('button', { name: addLabel })),
		);

		await fireEvent.click(screen.getByRole('button', { name: addLabel }));
		const secondActionLabel = m.workspace_open_surface({ surface: m.workspace_surface_files() });
		const menuAction = await screen.findByRole('menuitem', { name: secondActionLabel });
		menuAction.focus();
		await rendered.rerender({
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 260, controlsWidth: 28 },
		});
		await waitFor(() =>
			expect(document.activeElement).toBe(screen.getByRole('button', { name: secondActionLabel })),
		);
		expect(screen.getByRole('button', { name: addLabel })).toBeTruthy();
		expect(screen.queryByRole('menuitem', { name: secondActionLabel })).toBeNull();
	});

	it('keeps retained action focus across an open menu focus-scope refresh', async () => {
		const openAutoFocus = vi.spyOn(WorkspaceWindowAddMenuState.prototype, 'handleOpenAutoFocus');
		const executor = workspaceWindow([chatSurface.id]);
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 200, controlsWidth: 28 },
		});
		try {
			const trigger = screen.getByRole('button', { name: m.workspace_add_to_window() });
			await fireEvent.click(trigger);
			const menu = await screen.findByRole('menu');
			await waitFor(() => expect(openAutoFocus).toHaveBeenCalled());
			const owner = openAutoFocus.mock.contexts.at(-1);
			if (!(owner instanceof WorkspaceWindowAddMenuState)) {
				throw new Error('Missing mounted add-menu controller.');
			}
			const retainedLabel = m.workspace_open_surface({ surface: m.workspace_surface_files() });
			const retainedAction = screen.getByRole('menuitem', { name: retainedLabel });
			retainedAction.focus();

			const refreshClose = new CustomEvent('focusScope.onCloseAutoFocus', { cancelable: true });
			owner.handleCloseAutoFocus(refreshClose);
			expect(refreshClose.defaultPrevented).toBe(true);
			owner.handleOpenAutoFocus(
				new CustomEvent('focusScope.onOpenAutoFocus', { cancelable: true }),
			);
			await rendered.rerender({
				windowId: executor.id,
				tabs: executor.tabs,
				measure: { naturalWidth: 200, viewportWidth: 230, controlsWidth: 28 },
			});
			await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
			expect(
				rendered.container.querySelectorAll('[data-workspace-window-add-inline]'),
			).toHaveLength(1);
			expect(screen.getByRole('menu')).toBe(menu);
			expect(screen.getByRole('menuitem', { name: retainedLabel })).toBe(retainedAction);
			expect(document.activeElement).toBe(retainedAction);

			await fireEvent.keyDown(retainedAction, { key: 'Escape' });
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
			await waitFor(() => expect(document.activeElement).toBe(trigger));
			const actualClose = new CustomEvent('focusScope.onCloseAutoFocus', { cancelable: true });
			owner.handleCloseAutoFocus(actualClose);
			expect(actualClose.defaultPrevented).toBe(false);
		} finally {
			openAutoFocus.mockRestore();
		}
	});

	it('moves saved terminals into the inline terminal menu', async () => {
		runtime.terminalSessions = [
			{ metadata: { terminalId: 'terminal-seven', displaySequence: 7, title: 'Build logs' } },
		];
		const executor = workspaceWindow([chatSurface.id]);
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});

		await waitFor(() =>
			expect(
				rendered.container.querySelectorAll('[data-workspace-window-add-inline]'),
			).toHaveLength(6),
		);
		expect(screen.queryByRole('button', { name: m.workspace_add_to_window() })).toBeNull();
		const trigger = screen.getByRole('button', { name: m.workspace_terminal_actions() });
		expect(trigger.getAttribute('data-workspace-window-add-terminal-trigger')).toBe('window-main');

		await fireEvent.click(trigger);
		const menu = document.querySelector<HTMLElement>(
			'[data-workspace-window-add-terminal-menu="window-main"]',
		)!;
		const newTerminal = within(menu).getByRole('menuitem', { name: m.workspace_new_terminal() });
		const separator = menu.querySelector<HTMLElement>('[data-slot="dropdown-menu-separator"]')!;
		const openTerminals = within(menu).getByText(m.workspace_open_terminals());
		const savedTerminal = within(menu).getByRole('menuitem', { name: 'Build logs' });

		expect(within(menu).getAllByRole('menuitem')).toEqual([newTerminal, savedTerminal]);
		expect(separator.previousElementSibling).toBe(newTerminal);
		expect(separator.nextElementSibling).toBe(openTerminals);
		expect(openTerminals.nextElementSibling).toBe(savedTerminal);

		await fireEvent.click(newTerminal);
		expect(createTerminal).toHaveBeenCalledWith(
			'window-main',
			'workspace-window:window-main',
			undefined,
		);
		await fireEvent.click(trigger);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Build logs' }));
		expect(openTerminalSession).toHaveBeenCalledWith('terminal-seven', 'window-main');
	});

	it.each(['inline', 'overflow'])(
		'offers explicit Local browser creation for an unavailable default in %s',
		async (layout) => {
			runtime.browserDefault = 'remote';
			browserHosts.current = [{ id: 'local', label: 'Local', available: true, full: false }];
			const executor = workspaceWindow([chatSurface.id]);
			render(WorkspaceWindowAddMenu, {
				windowId: executor.id,
				tabs: executor.tabs,
				measure: {
					naturalWidth: 100,
					viewportWidth: layout === 'inline' ? 1000 : 80,
					controlsWidth: 28,
				},
			});
			if (layout === 'overflow') {
				await fireEvent.click(
					await screen.findByRole('button', { name: m.workspace_add_to_window() }),
				);
			}
			await fireEvent.click(
				await screen.findByRole(layout === 'inline' ? 'button' : 'menuitem', {
					name: m.browser_new_tab(),
				}),
			);
			expect(createBrowserTab).not.toHaveBeenCalled();
			await fireEvent.click(await screen.findByRole('menuitem', { name: 'Local' }));
			expect(createBrowserTab).toHaveBeenCalledWith('local', 'window-main');
		},
	);

	it('creates browser tabs on a chosen host and opens tabs an agent left unplaced', async () => {
		browserHosts.current = [
			{ id: 'local', label: 'Local', available: true, full: false },
			{ id: 'remote', label: 'Build Server', available: true, full: false },
		];
		runtime.browserTabs = [
			{
				ref: { executorId: 'remote', runtimeId: 'runtime-2', tabId: 'agent-tab' },
				tab: {
					tabId: 'agent-tab',
					url: 'http://localhost:5173/',
					title: 'Preview',
					loading: false,
					canGoBack: false,
					canGoForward: false,
					holder: 'agent',
					openedBy: 'agent',
					viewport: { width: 1280, height: 800, deviceScaleFactor: 1 },
					dialog: null,
					downloads: [],
					createdAtMs: 1,
				},
			},
		];
		const executor = workspaceWindow([chatSurface.id]);
		render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});

		const trigger = await screen.findByRole('button', { name: m.browser_tab_actions() });
		await fireEvent.click(trigger);
		const menu = document.querySelector<HTMLElement>(
			'[data-workspace-window-add-browser-menu="window-main"]',
		)!;
		expect(within(menu).getByText(m.browser_open_tabs())).toBeTruthy();
		await fireEvent.click(within(menu).getByRole('menuitem', { name: /Preview/ }));
		expect(openBrowserTab).toHaveBeenCalledWith(runtime.browserTabs[0]!.ref, 'window-main');

		await fireEvent.click(trigger);
		const reopened = document.querySelector<HTMLElement>(
			'[data-workspace-window-add-browser-menu="window-main"]',
		)!;
		await fireEvent.click(within(reopened).getByText(m.browser_new_tab()));
		await fireEvent.click(await screen.findByRole('menuitem', { name: 'Build Server' }));
		expect(createBrowserTab).toHaveBeenCalledWith('remote', 'window-main');
	});

	it('restores focus from the inline terminal menu to plus when actions overflow', async () => {
		runtime.terminalSessions = [
			{ metadata: { terminalId: 'terminal-seven', displaySequence: 7, title: 'Build logs' } },
		];
		const executor = workspaceWindow([chatSurface.id]);
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});
		const terminalTrigger = await screen.findByRole('button', {
			name: m.workspace_terminal_actions(),
		});
		terminalTrigger.focus();

		await rendered.rerender({
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
		});

		await waitFor(() =>
			expect(document.activeElement).toBe(
				screen.getByRole('button', { name: m.workspace_add_to_window() }),
			),
		);
	});

	it('restores plus and menu-item focus to the sole inline terminal menu', async () => {
		const kinds = [
			'tickets',
			'git',
			'git-history',
			'git-compare',
			'pull-requests',
			'files',
			'commit',
			'chat-map',
			'chat-canvas',
			'chat-board',
			'usage',
		] as const;
		const singletonSurfaces = kinds.map((kind) => portableSingletonDescriptor(kind));
		runtime.surfaces = Object.fromEntries(
			singletonSurfaces.map((surface) => [surface.id, surface]),
		);
		runtime.terminalSessions = [
			{ metadata: { terminalId: 'terminal-seven', displaySequence: 7, title: 'Build logs' } },
		];
		const executor = workspaceWindow(singletonSurfaces.map((surface) => surface.id));
		const rendered = render(WorkspaceWindowAddMenu, {
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
		});
		const plusTrigger = screen.getByRole('button', { name: m.workspace_add_to_window() });
		plusTrigger.focus();

		await rendered.rerender({
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});
		await waitFor(() =>
			expect(document.activeElement).toBe(
				screen.getByRole('button', { name: m.workspace_terminal_actions() }),
			),
		);

		await rendered.rerender({
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 200, viewportWidth: 0, controlsWidth: 28 },
		});
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));
		const newTerminalItem = await screen.findByRole('menuitem', {
			name: m.workspace_new_terminal(),
		});
		newTerminalItem.focus();

		await rendered.rerender({
			windowId: executor.id,
			tabs: executor.tabs,
			measure: { naturalWidth: 100, viewportWidth: 1_000, controlsWidth: 28 },
		});
		await waitFor(() =>
			expect(document.activeElement).toBe(
				screen.getByRole('button', { name: m.workspace_terminal_actions() }),
			),
		);
	});

	it('keeps view commands canonical and terminal options at the bottom', async () => {
		const kinds = [
			'git',
			'git-history',
			'git-compare',
			'pull-requests',
			'files',
			'commit',
			'chat-map',
			'chat-canvas',
			'chat-board',
		] as const;
		runtime.surfaces = Object.fromEntries(
			[chatSurface, ...kinds.map((kind) => portableSingletonDescriptor(kind))].map((surface) => [
				surface.id,
				surface,
			]),
		);
		runtime.terminalSessions = [
			{ metadata: { terminalId: 'terminal-seven', displaySequence: 7, title: 'Build logs' } },
		];
		renderTitleBar(workspaceWindow([chatSurface.id]));

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_add_to_window() }));

		expect(screen.queryByText('Open views')).toBeNull();
		const menu = document.querySelector<HTMLElement>(
			'[data-workspace-window-add-menu="window-main"]',
		)!;
		const items = screen.getAllByRole('menuitem');
		const openWorkflows = m.workspace_open_surface({ surface: m.workflow_sidebar_title() });
		expect(screen.queryByRole('menuitem', { name: openWorkflows })).toBeNull();
		const viewLabels = [
			m.workspace_git_views(),
			m.workspace_open_surface({ surface: m.workspace_surface_files() }),
			m.workspace_open_surface({ surface: m.tickets_title() }),
			m.workspace_open_surface({ surface: m.workspace_surface_usage() }),
			m.workspace_chat_views(),
			m.workspace_github_views(),
		];
		const viewItems = viewLabels.map((label) => screen.getByRole('menuitem', { name: label }));
		const newTerminal = screen.getByRole('menuitem', { name: m.workspace_new_terminal() });
		const separator = menu.querySelector<HTMLElement>('[data-slot="dropdown-menu-separator"]')!;
		const openTerminals = screen.getByText(m.workspace_open_terminals());
		const terminal = screen.getByRole('menuitem', { name: 'Build logs' });

		expect(items).toEqual([...viewItems, newTerminal, terminal]);
		expect(separator.previousElementSibling).toBe(newTerminal);
		expect(separator.nextElementSibling).toBe(openTerminals);
		expect(openTerminals.nextElementSibling).toBe(terminal);
	});

	it('closes the plus menu when New Terminal enters its busy state', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id]));
		const trigger = screen.getByRole('button', { name: m.workspace_add_to_window() });
		await fireEvent.click(trigger);
		await fireEvent.click(screen.getByRole('menuitem', { name: m.workspace_new_terminal() }));

		expect(createTerminal).toHaveBeenCalledWith(
			'window-main',
			'workspace-window:window-main',
			undefined,
		);
		await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'));
	});

	it('keeps creation actions out of the current-tab menu', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id]));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));

		expect(screen.queryByRole('menuitem', { name: m.workspace_new_terminal() })).toBeNull();
		expect(screen.queryByRole('menuitem', { name: m.workspace_git_views() })).toBeNull();
		expect(
			screen.queryByRole('menuitem', {
				name: m.workspace_open_surface({ surface: m.workspace_surface_files() }),
			}),
		).toBeNull();
	});

	it('shows standard copy rows below the active Chat tab actions', async () => {
		const fullProjectPath = '/workspace/clients/acme/products/garcon/project-a';
		const displayProjectPath = '…/acme/products/garcon/project-a';
		runtime.chatSessions = { 'chat-a': { projectPath: fullProjectPath } };
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		const trigger = screen.getByRole('button', { name: m.workspace_window_actions() });
		await fireEvent.click(trigger);

		const menu = document.querySelector<HTMLElement>('[data-workspace-window-menu="window-main"]')!;
		const projectPathItem = within(menu).getByRole('menuitem', {
			name: `${m.workspace_chat_metadata_copy_project_path()}: ${fullProjectPath}`,
		});
		const chatId = within(menu).getByRole('menuitem', {
			name: `${m.workspace_chat_metadata_copy_chat_id()}: chat-a`,
		});
		const lastMovementAction = menu.querySelector(
			'[data-workspace-window-tab-action="move-new-bottom"]',
		);
		const metadataSeparator = menu.querySelector('[data-workspace-chat-metadata-separator]');
		const closeAction = menu.querySelector('[data-workspace-window-tab-action="close-tab"]');
		const tabActionsSeparator = menu.querySelector('[data-workspace-window-tab-actions-separator]');
		const projectPathValue = within(projectPathItem).getByText(displayProjectPath);
		const chatIdValue = within(chatId).getByText('chat-a');

		expect(projectPathItem.textContent).toContain(m.workspace_chat_metadata_copy_project_path());
		expect(projectPathItem.textContent).toContain(displayProjectPath);
		expect(projectPathItem.textContent).not.toContain(fullProjectPath);
		expect(chatId.textContent).toContain(m.workspace_chat_metadata_copy_chat_id());
		expect(chatId.textContent).toContain('chat-a');
		expect(menu.querySelector('[data-workspace-chat-metadata]')).toBeNull();
		expect(projectPathItem.parentElement).toBe(menu);
		const closeOthersAction = menu.querySelector(
			'[data-workspace-window-tab-action="close-other-windows"]',
		);
		const closeOtherTabsAction = within(menu).getByRole('menuitem', {
			name: m.workspace_close_other_tabs(),
		});
		expect(lastMovementAction?.nextElementSibling).toBe(closeOtherTabsAction);
		expect(closeOtherTabsAction.nextElementSibling).toBe(closeOthersAction);
		expect(closeOthersAction?.nextElementSibling).toBe(closeAction);
		expect(closeAction?.nextElementSibling).toBe(tabActionsSeparator);
		expect(tabActionsSeparator?.nextElementSibling).toBe(projectPathItem);
		expect(projectPathItem.nextElementSibling).toBe(chatId);
		expect(chatId.nextElementSibling).toBe(metadataSeparator);
		expect(projectPathValue.getAttribute('title')).toBe(fullProjectPath);
		expect(chatIdValue.getAttribute('title')).toBe('chat-a');
		expect(projectPathValue.classList).toContain('text-muted-foreground');
		expect(projectPathValue.classList).not.toContain('font-mono');
		expect(chatIdValue.classList).not.toContain('font-mono');

		await fireEvent.click(projectPathItem);
		await waitFor(() => expect(copyToClipboard).toHaveBeenCalledWith(fullProjectPath));
		await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'));

		await fireEvent.click(trigger);
		const reopenedMenu = document.querySelector<HTMLElement>(
			'[data-workspace-window-menu="window-main"]',
		)!;
		const reopenedChatId = within(reopenedMenu).getByRole('menuitem', {
			name: `${m.workspace_chat_metadata_copy_chat_id()}: chat-a`,
		});
		await fireEvent.click(reopenedChatId);
		await waitFor(() => expect(copyToClipboard).toHaveBeenCalledWith('chat-a'));
		await waitFor(() => expect(trigger.getAttribute('aria-expanded')).toBe('false'));
	});

	it.each(['dropdown', 'context'] as const)(
		'copies the target file path from the %s menu',
		async (kind) => {
			const path = '/workspace/clients/acme/products/garcon/README.md';
			runtime.surfaces[fileSurface.id] = fileSurface;
			runtime.fileSessions[fileSurface.fileSessionId] = { fullPath: path };
			renderTitleBar(
				workspaceWindow(
					[chatSurface.id, fileSurface.id],
					kind === 'dropdown' ? fileSurface.id : chatSurface.id,
				),
			);
			if (kind === 'dropdown') {
				await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
			} else {
				await fireEvent.contextMenu(screen.getByRole('tab', { name: 'README.md' }));
			}
			const item = await screen.findByRole('menuitem', { name: `Copy file path: ${path}` });
			const value = within(item).getByText('…/acme/products/garcon/README.md');
			expect(value.title).toBe(path);
			expect(value.classList).toContain('text-muted-foreground');
			expect(item.querySelector('svg')).not.toBeNull();
			expect(
				item.previousElementSibling?.hasAttribute('data-workspace-window-tab-actions-separator'),
			).toBe(true);
			await fireEvent.click(item);
			await waitFor(() => expect(copyToClipboard).toHaveBeenCalledWith(path));
			await waitFor(() =>
				expect(screen.queryByRole('menuitem', { name: `Copy file path: ${path}` })).toBeNull(),
			);
		},
	);

	it('uses the clicked tab as the full context-menu target', async () => {
		const projectPath = '/workspace/project-a';
		runtime.chatSessions = { 'chat-a': { projectPath } };
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id));

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		expect(document.querySelector('[data-workspace-copy-item]')).toBeNull();
		await fireEvent.keyDown(document, { key: 'Escape' });
		await waitFor(() =>
			expect(document.querySelector('[data-workspace-window-tab-menu="dropdown"]')).toBeNull(),
		);

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		const projectPathItem = await screen.findByRole('menuitem', {
			name: `${m.workspace_chat_metadata_copy_project_path()}: ${projectPath}`,
		});
		const contextMenu = projectPathItem.closest<HTMLElement>(
			`[data-workspace-window-tab-context-menu="${chatSurface.id}"]`,
		)!;
		expect(
			Array.from(
				contextMenu.querySelectorAll<HTMLElement>('[data-workspace-window-tab-action]'),
				(item) => item.dataset.workspaceWindowTabAction,
			),
		).toEqual(localTabActionOrder);

		await fireEvent.click(projectPathItem);
		await waitFor(() => expect(copyToClipboard).toHaveBeenCalledWith(projectPath));
	});

	it.each([chatSurface, fileSurface, gitSurface, terminalSurface])(
		'omits Pop out for $type tabs while keeping maximize',
		async (surface) => {
			runtime.surfaces[surface.id] = surface;
			renderTitleBar(workspaceWindow([surface.id]));
			expect(screen.getByRole('button', { name: m.workspace_fullscreen() })).toBeTruthy();
			await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
			expect(screen.queryByRole('menuitem', { name: 'Pop out' })).toBeNull();
			await fireEvent.keyDown(document, { key: 'Escape' });
			await waitFor(() =>
				expect(document.querySelector('[data-workspace-window-tab-menu="dropdown"]')).toBeNull(),
			);
			await fireEvent.contextMenu(screen.getByRole('tab'));
			await screen.findByRole('menuitem', { name: m.workspace_close_tab() });
			expect(screen.queryByRole('menuitem', { name: 'Pop out' })).toBeNull();
		},
	);

	it('closes the active movable tab from the window menu', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		expect(document.querySelector('[data-workspace-copy-item]')).toBeNull();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.workspace_close_tab() }));

		expect(closeSurface).toHaveBeenCalledWith(gitSurface.id);
	});

	it('keeps the active tab from the window menu', async () => {
		runtime.closeBlocked = false;
		renderTitleBar(workspaceWindow([gitSurface.id, chatSurface.id], chatSurface.id));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.workspace_close_other_tabs() }));
		expect(closeOtherTabs).toHaveBeenCalledWith('window-main', chatSurface.id);
	});

	it('keeps the right-clicked tab even when another tab is active', async () => {
		runtime.closeBlocked = false;
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id));
		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		await fireEvent.click(
			await screen.findByRole('menuitem', { name: m.workspace_close_other_tabs() }),
		);
		expect(closeOtherTabs).toHaveBeenCalledWith('window-main', chatSurface.id);
	});

	it('disables closing other tabs when the close policy blocks it', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id]));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		const action = screen.getByRole('menuitem', { name: m.workspace_close_other_tabs() });
		expect(action.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(action);
		expect(closeOtherTabs).not.toHaveBeenCalled();
	});

	it('closes other windows relative to the menu window', async () => {
		runtime.windowCount = 3;
		runtime.closeBlocked = false;
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		await fireEvent.click(
			screen.getByRole('menuitem', { name: m.workspace_close_other_windows() }),
		);
		expect(closeOtherWindows).toHaveBeenCalledWith('window-main');
	});

	it('disables closing other windows when the close policy blocks it', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		const action = screen.getByRole('menuitem', { name: m.workspace_close_other_windows() });
		expect(action.getAttribute('aria-disabled')).toBe('true');
		await fireEvent.click(action);
		expect(closeOtherWindows).not.toHaveBeenCalled();
	});

	it('places active-tab movement actions before current-tab actions', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));

		const menu = document.querySelector('[data-workspace-window-menu="window-main"]')!;
		const actions = Array.from(
			menu.querySelectorAll<HTMLElement>('[data-workspace-window-tab-action]'),
		);
		expect(actions.map((item) => item.dataset.workspaceWindowTabAction)).toEqual(
			localTabActionOrder,
		);
		const separator = menu.querySelector('[data-workspace-window-tab-actions-separator]');
		expect(separator).toBeTruthy();
		expect(actions.at(-1)?.nextElementSibling).toBe(separator);
		expect(actions.at(-1)?.getAttribute('data-variant')).toBe('default');

		await fireEvent.click(screen.getByRole('menuitem', { name: m.workspace_move_tab_left() }));
		expect(moveTabToWindow).toHaveBeenCalledWith(gitSurface.id, 'window-main', 0);
	});

	it('moves Chat directionally from the current-tab menu', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		await fireEvent.click(
			screen.getByRole('menuitem', { name: m.workspace_move_tab_to_new_window_right() }),
		);

		expect(moveTabToNewWindow).toHaveBeenCalledWith(chatSurface.id, 'window-main', 'right');
	});

	it.each(['window-main', 'window-two'] as const)(
		'restores the window-menu trigger only while its window remains current (%s)',
		async (currentWindowId) => {
			renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
			const trigger = screen.getByRole('button', { name: m.workspace_window_actions() });
			trigger.focus();
			await fireEvent.click(trigger);
			const move = await screen.findByRole('menuitem', {
				name: m.workspace_move_tab_to_new_window_right(),
			});
			move.focus();
			noteWindowChromeFocus.mockClear();
			moveTabToNewWindow.mockImplementationOnce(async () => {
				runtime.currentWindowId = currentWindowId;
			});

			await fireEvent.click(move);
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

			if (currentWindowId === 'window-main') {
				expect(document.activeElement).toBe(trigger);
				expect(noteWindowChromeFocus).toHaveBeenCalled();
			} else {
				expect(document.activeElement).not.toBe(trigger);
				expect(noteWindowChromeFocus).not.toHaveBeenCalled();
			}
		},
	);

	it('does not restore pre-menu focus when its source window is removed', async () => {
		const previousFocus = document.createElement('button');
		document.body.append(previousFocus);
		try {
			const { unmount } = renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
			previousFocus.focus();
			await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
			const move = await screen.findByRole('menuitem', {
				name: m.workspace_move_tab_to_new_window_right(),
			});
			move.focus();
			const restoreFocus = vi.spyOn(previousFocus, 'focus');

			await unmount();

			expect(restoreFocus).not.toHaveBeenCalled();
		} finally {
			previousFocus.remove();
		}
	});

	it('restores the window-menu trigger on Escape without a focus handoff', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		const trigger = screen.getByRole('button', { name: m.workspace_window_actions() });
		trigger.focus();
		await fireEvent.click(trigger);
		const move = await screen.findByRole('menuitem', {
			name: m.workspace_move_tab_to_new_window_right(),
		});
		move.focus();

		await fireEvent.keyDown(move, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());

		expect(document.activeElement).toBe(trigger);
		expect(moveTabToNewWindow).not.toHaveBeenCalled();
	});

	it.each(['window-main', 'window-two'] as const)(
		'does not capture unrelated focus on the first touch open of a window menu (current: %s)',
		async (currentWindowId) => {
			const layers = new TransientLayerRegistry(new WorkspaceInteractionGate());
			runtime.transientLayers = layers;
			renderTitleBar(workspaceWindow([chatSurface.id]));
			const trigger = screen.getByRole('button', { name: m.workspace_window_actions() });
			const otherControl = screen.getByRole('button', { name: m.workspace_fullscreen() });
			otherControl.focus();
			await fireEvent.pointerUp(trigger, { pointerType: 'touch' });
			const close = await screen.findByRole('menuitem', { name: m.workspace_close_tab() });
			close.focus();
			runtime.currentWindowId = currentWindowId;
			expect(layers.handleEscape(new KeyboardEvent('keydown', { key: 'Escape' }))).toBe(true);
			await waitFor(() => expect(screen.queryByRole('menu')).toBeNull());
			expect(document.activeElement).not.toBe(otherControl);
			if (currentWindowId === 'window-main') expect(document.activeElement).toBe(trigger);
			else expect(document.activeElement).not.toBe(trigger);
		},
	);

	it('offers every other window as a Chat move destination', async () => {
		const executor = workspaceWindow([chatSurface.id, gitSurface.id]);
		runtime.windowCount = 2;
		runtime.desktopRoot = twoWindowRoot(executor.tabs, otherChatSurface.id);
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[gitSurface.id]: gitSurface,
			[otherChatSurface.id]: otherChatSurface,
		};
		renderTitleBar(executor);
		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		await fireEvent.click(
			screen.getByRole('menuitem', {
				name: m.workspace_move_to_window({ window: 'Chat B' }),
			}),
		);

		expect(moveTabToWindow).toHaveBeenCalledWith(chatSurface.id, 'window-two', undefined);

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		await fireEvent.click(
			await screen.findByRole('menuitem', {
				name: m.workspace_move_to_window({ window: 'Chat B' }),
			}),
		);
		expect(moveTabToWindow).toHaveBeenCalledTimes(2);
	});

	it('keeps long move-destination labels on one truncated line in both tab menus', async () => {
		const executor = workspaceWindow([chatSurface.id, gitSurface.id]);
		const destinationTitle =
			'Chat B with a deliberately long title that cannot fit inside the destination menu';
		const moveLabel = m.workspace_move_to_window({ window: destinationTitle });
		const resolveLabel = (surfaceId: string): string =>
			surfaceId === otherChatSurface.id ? destinationTitle : labelFor(surfaceId);
		runtime.windowCount = 2;
		runtime.desktopRoot = twoWindowRoot(executor.tabs, otherChatSurface.id);
		runtime.surfaces = {
			[chatSurface.id]: chatSurface,
			[gitSurface.id]: gitSurface,
			[otherChatSurface.id]: otherChatSurface,
		};
		renderTitleBar(executor, true, resolveLabel);

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		const actionsItem = screen.getByRole('menuitem', { name: moveLabel });
		const actionsLabel = actionsItem.querySelector('span');
		expect(actionsItem.className).toContain('min-w-0');
		expect(actionsItem.getAttribute('title')).toBe(moveLabel);
		expect(actionsLabel?.className).toContain('truncate');
		expect(actionsLabel?.textContent).toBe(moveLabel);

		await fireEvent.keyDown(document, { key: 'Escape' });
		await waitFor(() => expect(screen.queryByRole('menuitem', { name: moveLabel })).toBeNull());

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		const contextItem = await screen.findByRole('menuitem', { name: moveLabel });
		const contextLabel = contextItem.querySelector('span');
		expect(contextItem.className).toContain('min-w-0');
		expect(contextItem.getAttribute('title')).toBe(moveLabel);
		expect(contextLabel?.className).toContain('truncate');
		expect(contextLabel?.textContent).toBe(moveLabel);
	});

	it('offers keyboard-accessible ordering for movable local tabs', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id));
		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Git' }));
		await fireEvent.click(
			await screen.findByRole('menuitem', { name: m.workspace_move_tab_left() }),
		);

		await waitFor(() =>
			expect(moveTabToWindow).toHaveBeenCalledWith('singleton:git', 'window-main', 0),
		);
	});

	it('moves Chat directionally from the tab context menu', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		await fireEvent.click(
			await screen.findByRole('menuitem', {
				name: m.workspace_move_tab_to_new_window_right(),
			}),
		);

		await waitFor(() =>
			expect(moveTabToNewWindow).toHaveBeenCalledWith(chatSurface.id, 'window-main', 'right'),
		);
	});

	it('places neutral close actions after directional actions in the context menu', async () => {
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id], gitSurface.id));
		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Git' }));
		const below = await screen.findByRole('menuitem', {
			name: m.workspace_move_tab_to_new_window_below(),
		});
		const close = screen.getByRole('menuitem', { name: m.workspace_close_tab() });

		const closeOthers = screen.getByRole('menuitem', { name: m.workspace_close_other_windows() });
		const otherTabs = screen.getByRole('menuitem', { name: m.workspace_close_other_tabs() });
		expect(below.nextElementSibling).toBe(otherTabs);
		expect(otherTabs.nextElementSibling).toBe(closeOthers);
		expect(closeOthers.nextElementSibling).toBe(close);
		expect(close.getAttribute('data-variant')).toBe('default');
	});

	it('disables directional new-window actions in both tab menus at the window cap', async () => {
		const executor = workspaceWindow([chatSurface.id, gitSurface.id]);
		const directionalActionLabels = [
			m.workspace_move_tab_to_new_window_left(),
			m.workspace_move_tab_to_new_window_right(),
			m.workspace_move_tab_to_new_window_above(),
			m.workspace_move_tab_to_new_window_below(),
		];
		runtime.windowCount = 4;
		runtime.desktopRoot = fourWindowRoot(executor.tabs);
		renderTitleBar(executor);

		await fireEvent.click(screen.getByRole('button', { name: m.workspace_window_actions() }));
		for (const label of directionalActionLabels) {
			expect(
				screen.getByRole('menuitem', { name: label }).getAttribute('data-disabled'),
			).not.toBeNull();
		}
		await fireEvent.keyDown(document, { key: 'Escape' });
		await waitFor(() =>
			expect(
				screen.queryByRole('menuitem', {
					name: m.workspace_move_tab_to_new_window_right(),
				}),
			).toBeNull(),
		);

		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));
		for (const label of directionalActionLabels) {
			expect(
				(await screen.findByRole('menuitem', { name: label })).getAttribute('data-disabled'),
			).not.toBeNull();
		}
	});

	it('shows the final Chat close action as disabled', async () => {
		runtime.surfaceCloseBlocked = true;
		renderTitleBar(workspaceWindow([chatSurface.id, gitSurface.id]));
		await fireEvent.contextMenu(screen.getByRole('tab', { name: 'Chat A' }));

		const close = await screen.findByRole('menuitem', { name: m.workspace_close_tab() });
		expect(close.getAttribute('data-disabled')).not.toBeNull();
	});
});
