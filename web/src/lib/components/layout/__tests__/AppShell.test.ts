import { ChatSettingsMutations } from '$lib/chat/sessions/chat-settings-mutations.js';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi, onTestFinished } from 'vitest';
import { flushSync, tick } from 'svelte';
import {
	AppShellBreakpointWorkspace,
	AppShellLocalSettingsState,
	AppShellSelectionState,
	AppShellTerminalsState,
} from './app-shell-breakpoint-workspace.svelte.js';
import { reduceWorkspaceLayout } from '$lib/workspace/workspace-layout.svelte.js';
import { CANONICAL_WINDOW_ID } from '$lib/workspace/canonical-layout';
import { portableSingletonDescriptor } from '$lib/workspace/surface-types.js';
import { HOVER_CAPABLE_MEDIA_QUERY } from '$lib/layout/desktop-layout.js';
import { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import { TransientLayerRegistry } from '$lib/workspace/transient-layers.svelte.js';
import { WorkspaceInteractionGate } from '$lib/workspace/workspace-interaction-gate.svelte.js';
import { page } from '$app/state';
import type { WorkspaceCoordinator } from '$lib/workspace/workspace-coordinator.svelte.js';
import type { WorkspaceShortcutDispatcher } from '$lib/workspace/workspace-shortcuts.js';
import type { TicketsController } from '$lib/tickets/catalog/tickets-controller.svelte.js';
import { NotificationsStore } from '$lib/stores/notifications.svelte.js';
import type { WorkbenchCommandRegistry } from '$lib/app/workbench-commands.svelte.js';
import { ConversationCommandsRegistry } from '$lib/app/conversation-commands.svelte.js';
import type { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { searchNavigationPort } from './app-shell-search-navigation-test-port.js';
import { testConversationCommands } from '$lib/app/__tests__/conversation-commands-fixture.js';
import { NavigationStore } from '$lib/stores/navigation';
import type { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import type { SidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte';
import type { TranscriptSearchController } from '$lib/sidebar/search/transcript-search-controller.svelte.js';
import { chat, delegated } from '$lib/sidebar/display/__tests__/sidebar-fixtures';
import * as sidebarRows from '$lib/sidebar/display/sidebar-row-model';
import * as m from '$lib/paraglide/messages.js';
import { MinuteClockStore } from '$lib/stores/minute-clock.svelte';
import { formatRelativeTimestamp } from '$lib/utils/relative-timestamp';
import ChatSummary from '../../chat/ChatSummary.svelte';
import * as chatApi from '$lib/api/chats';
import { createAppShellSidebarOrder } from '../app-shell-sidebar-order';
import { AppShellWorkflowWorkspaceStub } from './app-shell-workflow-workspace-stub.svelte.js';
import { AppShellSidebarRosterStub } from './app-shell-sidebar-roster-stub.svelte.js';
import type { WorkflowSidebarRun } from '$shared/workflow-types';
import { workflowRunSurface } from '$lib/workspace/surface-types.js';
import {
	SURFACE_KIND_BEHAVIOUR,
	SURFACE_KINDS_UNDER_TEST,
	snapshotWithActivePhoneSurface,
	surfaceOfKind,
} from '$lib/workspace/__tests__/surface-kind-behaviour-fixtures.js';

const testContext = vi.hoisted(() => ({ current: null as Record<string, unknown> | null }));
const shortcuts = vi.hoisted(() => ({ userInteractionGeneration: 0 }) satisfies Pick<WorkspaceShortcutDispatcher, 'userInteractionGeneration'>);
const chatNavigation = vi.hoisted(() => ({
	gotoChat: vi.fn<(_chatId: string) => Promise<void>>(() => Promise.resolve()),
}));
const chatDraftContext = vi.hoisted(() => ({
	set: vi.fn<(_drafts: unknown) => void>(),
}));

vi.mock('$lib/chat/actions/chat-navigation.js', () => ({
	gotoChat: chatNavigation.gotoChat,
}));

vi.mock('$lib/context', () => ({
	setSidebarOrder: vi.fn(),
	getExecutors: () => ({ executors: [] }) satisfies Pick<ExecutorsStore, 'executors'>,
	getAppShell: () => testContext.current?.appShell,
	getChatSessions: () => testContext.current?.sessions,
	getGhCapability: () => testContext.current?.ghCapability,
	getLocalSettings: () => testContext.current?.localSettings,
	getMinuteClock: () => testContext.current?.minuteClock,
	getModelCatalog: () =>
		testContext.current?.modelCatalog ?? {
			forExecutor: () =>
				({ isValidated: false, apiProviderCatalog: [] }) satisfies Pick<
					ModelCatalogStore,
					'isValidated' | 'apiProviderCatalog'
				>,
		},
	getNavigation: () => testContext.current?.navigation,
	getNotifications: () => testContext.current?.notifications,
	getRemoteSettings: () => testContext.current?.remoteSettings,
	getSidebarProjectCollapse: () => testContext.current?.projectCollapse,
	getSidebarSearch: () => testContext.current?.sidebarSearch,
	getTerminalRegistry: () => testContext.current?.terminals,
	getWorkspaceCoordinator: () => testContext.current?.workspace,
	getWorkflowWorkspace: () => testContext.current?.workflows,
	getWorkspaceShortcuts: () => shortcuts,
	getWorkbenchCommands: () => testContext.current?.commands,
	getConversationCommands: () => testContext.current?.conversationCommands,
	getSingletonSurfaces: () => testContext.current?.singletons,
	getTransientLayers: () => testContext.current?.transientLayers,
	getOptionalTransientLayers: () => testContext.current?.transientLayers,
	getWs: () => testContext.current?.ws,
	setChatDrafts: chatDraftContext.set,
	setNewChatPromptDrafts: vi.fn(),
}));

vi.mock('$lib/components/workspace/WorkspaceRoot.svelte', async () => ({
	default: (await import('./AppShellWorkspaceRootStub.svelte')).default,
}));
vi.mock('../../sidebar/Sidebar.svelte', async () => ({
	default: (await import('./AppShellSidebarStub.svelte')).default,
}));
vi.mock('../ResizeHandle.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/workspace/BottomTabBar.svelte', async () => ({
	default: (await import('./AppShellBottomTabBarStub.svelte')).default,
}));
vi.mock('$lib/components/shared/NotificationHost.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('../../chat/new-chat/NewChatDialog.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('../../files/FileDirtyUnloadGuard.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/workspace/WorkspaceCloseGuard.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/chat/ChatActionDialogs.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/chat/HandoffForkDialog.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/chat/ChatProjectPathDialog.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/chat/ShareChatDialog.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/sidebar/SidebarTagDialog.svelte', async () => ({
	default: (await import('./AppShellGenericStub.svelte')).default,
}));
vi.mock('$lib/components/sidebar/search/SidebarSearchDialogs.svelte', async () => ({
	default: (await import('./AppShellSearchDialogsStub.svelte')).default,
}));

const AppShell = (await import('../AppShell.svelte')).default;
const kindCases = SURFACE_KINDS_UNDER_TEST.map((kind) => ({
	kind,
	...SURFACE_KIND_BEHAVIOUR[kind],
}));

function deferred<T>() {
	let resolve!: (value: T) => void;
	let reject!: (error: unknown) => void;
	const promise = new Promise<T>((resolvePromise, rejectPromise) => {
		resolve = resolvePromise;
		reject = rejectPromise;
	});
	return { promise, resolve, reject };
}

function sidebarRun(overrides: Partial<WorkflowSidebarRun> = {}): WorkflowSidebarRun {
	return {
		runId: 'run-a',
		name: 'Release note',
		status: 'completed',
		origin: { kind: 'manual' },
		updatedAt: '2026-01-02T00:00:00.000Z',
		journalVersion: 1,
		attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
		hasUnresolvedAttempts: false,
		links: [],
		linksTruncated: false,
		projectPath: '/workspace',
		executorId: 'local',
		childChatIds: [],
		ownedChatIds: [],
		isArchived: false,
		isPinned: false,
		...overrides,
	};
}

class TestMediaQueryList {
	readonly media: string;
	onchange: ((this: MediaQueryList, ev: MediaQueryListEvent) => unknown) | null = null;
	matches: boolean;
	readonly listeners = new Set<(event: MediaQueryListEvent) => void>();

	constructor(media: string, matches = false) {
		this.media = media;
		this.matches = matches;
	}

	addEventListener(
		_type: 'change',
		listener: (this: MediaQueryList, event: MediaQueryListEvent) => unknown,
	): void {
		this.listeners.add(listener);
	}

	removeEventListener(
		_type: 'change',
		listener: (this: MediaQueryList, event: MediaQueryListEvent) => unknown,
	): void {
		this.listeners.delete(listener);
	}

	addListener(listener: (this: MediaQueryList, event: MediaQueryListEvent) => unknown): void {
		this.listeners.add(listener);
	}

	removeListener(listener: (this: MediaQueryList, event: MediaQueryListEvent) => unknown): void {
		this.listeners.delete(listener);
	}

	dispatchEvent(event: Event): boolean {
		const mediaQuery = this as unknown as MediaQueryList;
		for (const listener of this.listeners) listener.call(mediaQuery, event as MediaQueryListEvent);
		this.onchange?.call(mediaQuery, event as MediaQueryListEvent);
		return !event.defaultPrevented;
	}

	setMatches(matches: boolean): void {
		this.matches = matches;
		const event = new Event('change');
		Object.defineProperties(event, {
			matches: { value: matches },
			media: { value: this.media },
		});
		this.dispatchEvent(event as MediaQueryListEvent);
	}
}

function setViewportWidth(width: number, dispatch = true): void {
	Object.defineProperty(window, 'innerWidth', { configurable: true, value: width });
	if (dispatch) window.dispatchEvent(new Event('resize'));
}

function stubVisualViewport(
	overrides: Partial<{
		width: number;
		height: number;
		offsetTop: number;
		offsetLeft: number;
		scale: number;
	}>,
): VisualViewport {
	const viewport = Object.assign(new EventTarget(), {
		offsetTop: 0,
		offsetLeft: 0,
		scale: 1,
		...overrides,
	}) as VisualViewport;
	vi.stubGlobal('visualViewport', viewport);
	return viewport;
}

function installContext(chats: ChatSessionRecord[] = []): AppShellBreakpointWorkspace {
	shortcuts.userInteractionGeneration = 0;
	const workspace = new AppShellBreakpointWorkspace();
	const appShell = new AppShellStore();
	vi.spyOn(appShell, 'setSidebarOpen');
	vi.spyOn(appShell, 'requestComposerFocus');
	vi.spyOn(appShell, 'requestSidebarRecenterToSelected');
	const transientLayers = new TransientLayerRegistry(new WorkspaceInteractionGate());
	const notifications = new NotificationsStore();
	vi.spyOn(notifications, 'error');
	vi.spyOn(notifications, 'info');
	vi.spyOn(notifications, 'hasKey');
	vi.spyOn(notifications, 'dismissKey');
	let selectedChatId: string | null = null;
	const sidebarRoster = new AppShellSidebarRosterStub();
	sidebarRoster.sidebarOrder = chats.map((entry) => entry.id);
	const sessions = {
		settingsMutations: new ChatSettingsMutations(),
		orderedChats: chats,
		get workflowRuns() {
			return sidebarRoster.workflowRuns;
		},
		set workflowRuns(runs) {
			sidebarRoster.workflowRuns = runs;
		},
		get sidebarOrder() {
			return sidebarRoster.sidebarOrder;
		},
		set sidebarOrder(order) {
			sidebarRoster.sidebarOrder = order;
		},
		get selectedChatId() {
			return selectedChatId;
		},
		selectedChat: null,
		lastSelectedChatId: null,
		isLoadingChats: false,
		chatListStatus: 'ready',
		chatListError: null,
		order: chats.map((entry) => entry.id),
		byId: {},
		setSelectedChatId: vi.fn((chatId: string | null) => {
			selectedChatId = chatId;
		}),
		rememberSelectedChat: vi.fn(),
		refreshChats: vi.fn(async () => undefined),
		retryChatList: vi.fn(async () => undefined),
		quietRefreshChats: vi.fn(async () => undefined),
		refreshOrderSnapshot: vi.fn(async () => true),
		isChatOptimisticallyArchived: vi.fn(() => false),
		projectPathRevision: vi.fn(() => 0),
		upsertServerChat: vi.fn(),
		hasChat: vi.fn(
			(chatId: string) => chatId === 'chat-test' || chats.some((entry) => entry.id === chatId),
		),
		removeChat: vi.fn(),
		deleteRemoteChat: vi.fn(async () => undefined),
		renameChat: vi.fn(async () => true),
		patchChat: vi.fn(),
	} satisfies Pick<
		ChatSessionsStore,
		| 'orderedChats'
		| 'workflowRuns'
		| 'sidebarOrder'
		| 'selectedChatId'
		| 'selectedChat'
		| 'lastSelectedChatId'
		| 'isLoadingChats'
		| 'chatListStatus'
		| 'chatListError'
		| 'order'
		| 'byId'
		| 'setSelectedChatId'
		| 'rememberSelectedChat'
		| 'refreshChats'
		| 'retryChatList'
		| 'quietRefreshChats'
		| 'settingsMutations'
		| 'refreshOrderSnapshot'
		| 'isChatOptimisticallyArchived'
		| 'projectPathRevision'
		| 'upsertServerChat'
		| 'hasChat'
		| 'removeChat'
		| 'deleteRemoteChat'
		| 'renameChat'
		| 'patchChat'
	>;
	testContext.current = {
		workspace,
		commands: {
			registerChatNavigation: vi.fn<WorkbenchCommandRegistry['registerChatNavigation']>(
				() => () => undefined,
			),
		} satisfies Pick<WorkbenchCommandRegistry, 'registerChatNavigation'>,
		conversationCommands: new ConversationCommandsRegistry(),
		transientLayers,
		navigation: new NavigationStore(),
		sessions,
		appShell,
		ws: {
			isConnected: false,
			connectionStatus: {
				phase: 'idle',
				episodeId: 0,
				reconnectAttempt: 0,
				lastConnectedAt: null,
			},
		},
		localSettings: new AppShellLocalSettingsState(),
		remoteSettings: { snapshot: null },
		minuteClock: { currentTime: new Date('2025-01-02T00:00:00.000Z') },
		terminals: new AppShellTerminalsState(),
		notifications,
		sidebarSearch: {
			activeQuery: '',
			filteredChats: [],
			allKnownTags: [],
			transcript: { transcriptSearchQuery: '' },
			resetDialogs: vi.fn(),
		} satisfies Pick<
			SidebarSearchStore,
			'activeQuery' | 'filteredChats' | 'allKnownTags' | 'resetDialogs'
		> & { transcript: Pick<TranscriptSearchController, 'transcriptSearchQuery'> },
		workflows: new AppShellWorkflowWorkspaceStub(),
		projectCollapse: { collapsedProjectKeys: new Set<string>() },
		ghCapability: { available: true },
	};
	return workspace;
}

function unifiedSessions() {
	return testContext.current!.sessions as {
		workflowRuns: WorkflowSidebarRun[];
		sidebarOrder: string[];
		refreshOrderSnapshot: ReturnType<typeof vi.fn>;
		quietRefreshChats: ReturnType<typeof vi.fn>;
		refreshChats: ReturnType<typeof vi.fn>;
		retryChatList: ReturnType<typeof vi.fn>;
		chatListStatus: ChatSessionsStore['chatListStatus'];
		chatListError: string | null;
	};
}

describe('AppShell responsive workspace binding', () => {
	let hoverMediaQuery: TestMediaQueryList;

	beforeEach(() => {
		setViewportWidth(1_024, false);
		hoverMediaQuery = new TestMediaQueryList(HOVER_CAPABLE_MEDIA_QUERY, true);
		vi.stubGlobal(
			'matchMedia',
			vi.fn((query: string) => {
				if (query === hoverMediaQuery.media) return hoverMediaQuery;
				throw new Error(`Unexpected media query: ${query}`);
			}),
		);
	});

	afterEach(() => {
		cleanup();
		page.url = new URL('http://localhost');
		document.querySelector('[data-mobile-sidebar-focus-trigger]')?.remove();
		testContext.current = null;
		vi.unstubAllGlobals();
		vi.restoreAllMocks();
		chatNavigation.gotoChat.mockReset();
		chatNavigation.gotoChat.mockResolvedValue(undefined);
		chatDraftContext.set.mockReset();
		searchNavigationPort.open.mockClear();
		searchNavigationPort.cancel.mockClear();
	});

	it.each([
		['pageshow', 390, false],
		['visibilitychange', 390, false],
		['resize', 390, true],
		['resize', 1024, false],
		['resize', 1024, true],
	] as const)(
		'restores CSS viewport sizing on %s at %ipx (hover: %s)',
		async (resumeEvent, width, canHover) => {
			setViewportWidth(width, false);
			hoverMediaQuery.setMatches(canHover);
			vi.stubGlobal('innerHeight', 800);
			const viewport = Object.assign(new EventTarget(), {
				height: 756,
				offsetTop: 0,
			}) satisfies Pick<
				VisualViewport,
				'height' | 'offsetTop' | 'addEventListener' | 'removeEventListener'
			>;
			vi.stubGlobal('visualViewport', viewport);
			const removeListener = vi.spyOn(viewport, 'removeEventListener');
			installContext();
			const appShell = testContext.current!.appShell as AppShellStore;
			appShell.keyboardHeight = 123;
			const view = render(AppShell);
			const style = document.documentElement.style;

			await waitFor(() => expect(appShell.keyboardHeight).toBe(0));
			expect(style.getPropertyValue('--app-height')).toBe('');
			expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
			expect(style.getPropertyValue('--app-viewport-center-y')).toBe('');

			viewport.height = 500;
			viewport.offsetTop = 120;
			viewport.dispatchEvent(new Event('resize'));
			await waitFor(() => expect(style.getPropertyValue('--app-height')).toBe('500px'));
			expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('120px');
			expect(style.getPropertyValue('--app-viewport-center-y')).toBe('370px');
			expect(appShell.keyboardHeight).toBe(300);

			vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
			document.dispatchEvent(new Event('visibilitychange'));
			viewport.height = 756;
			viewport.offsetTop = 0;
			vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
			const eventTarget = resumeEvent === 'visibilitychange' ? document : window;
			eventTarget.dispatchEvent(new Event(resumeEvent));
			await waitFor(() => expect(style.getPropertyValue('--app-height')).toBe(''));
			expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
			expect(style.getPropertyValue('--app-viewport-center-y')).toBe('');
			expect(appShell.keyboardHeight).toBe(0);

			viewport.height = 500;
			viewport.dispatchEvent(new Event('scroll'));
			await waitFor(() => expect(style.getPropertyValue('--app-height')).toBe('500px'));
			view.unmount();
			expect(removeListener).toHaveBeenCalledWith('resize', expect.any(Function));
			expect(removeListener).toHaveBeenCalledWith('scroll', expect.any(Function));
			expect(style.getPropertyValue('--app-height')).toBe('');
			expect(style.getPropertyValue('--app-viewport-offset-top')).toBe('');
			expect(style.getPropertyValue('--app-viewport-center-y')).toBe('');
			expect(appShell.keyboardHeight).toBe(0);
		},
	);

	it('binds iOS context menu suppression on mount and removes it on unmount', async () => {
		vi.stubGlobal('CSS', { supports: vi.fn(() => true) });
		installContext();
		const chrome = document.createElement('div');
		document.body.appendChild(chrome);
		const contextMenuAllowed = () =>
			chrome.dispatchEvent(
				new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }),
			);

		try {
			expect(contextMenuAllowed()).toBe(true);
			const view = render(AppShell);
			await waitFor(() => expect(contextMenuAllowed()).toBe(false));

			view.unmount();
			expect(contextMenuAllowed()).toBe(true);
		} finally {
			chrome.remove();
		}
	});

	it('leaves native context menus alone when WebKit touch-callout is unsupported', async () => {
		vi.stubGlobal('CSS', { supports: vi.fn(() => false) });
		installContext();
		const chrome = document.createElement('div');
		document.body.appendChild(chrome);

		try {
			const view = render(AppShell);
			await tick();
			expect(
				chrome.dispatchEvent(
					new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }),
				),
			).toBe(true);
			view.unmount();
		} finally {
			chrome.remove();
		}
	});

	it('returns focus to the original transcript if the parent picker trigger disappears', async () => {
		installContext([chat('child')]);
		render(AppShell);
		const trigger = screen.getByRole('button', { name: 'Open parent picker' });
		const viewport = screen.getByRole('button', { name: 'Transcript' });
		trigger.focus();
		await fireEvent.click(trigger);
		await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('combobox')));
		trigger.remove();
		await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		await waitFor(() => expect(document.activeElement).toBe(viewport));
	});

	it('reloads a chat through the attached conversation and then refreshes the list', async () => {
		installContext([chat('chat-a')]);
		const reload = vi.fn(async (_chatId: string) => {});
		(testContext.current!.conversationCommands as ConversationCommandsRegistry).attach(
			testConversationCommands({ reload }),
		);
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Reload first chat' }));

		await waitFor(() => expect(unifiedSessions().quietRefreshChats).toHaveBeenCalledOnce());
		expect(reload).toHaveBeenCalledExactlyOnceWith('chat-a');
		expect((testContext.current!.notifications as NotificationsStore).items).toEqual([]);
	});

	it('reports a failed reload while no conversation is attached', async () => {
		vi.spyOn(console, 'error').mockImplementation(() => {});
		installContext([chat('chat-a')]);
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Reload first chat' }));

		const notifications = testContext.current!.notifications as NotificationsStore;
		await waitFor(() =>
			expect(notifications.items.map((item) => item.message)).toContain(
				m.sidebar_chats_reload_failed({ detail: m.sidebar_chats_reload_view_unavailable() }),
			),
		);
		expect(unifiedSessions().quietRefreshChats).not.toHaveBeenCalled();
	});

	it('waits for the dialog close update and only opens the newest selection', async () => {
		installContext();
		render(AppShell);
		await waitFor(() => expect(screen.getByTestId('workspace-root-stub')).toBeTruthy());
		screen.getByRole('button', { name: 'First search result' }).click();
		screen.getByRole('button', { name: 'Second search result' }).click();
		expect(searchNavigationPort.open).not.toHaveBeenCalled();
		await waitFor(() =>
			expect(searchNavigationPort.open).toHaveBeenCalledExactlyOnceWith({
				chatId: 'second',
				target: null,
			}),
		);
	});

	it('a regular chat selection supersedes the pending search close handoff', async () => {
		installContext();
		render(AppShell);
		await waitFor(() => expect(screen.getByTestId('workspace-root-stub')).toBeTruthy());
		screen.getByRole('button', { name: 'First search result' }).click();
		screen.getByRole('button', { name: 'Select test chat' }).click();
		await waitFor(() => expect(chatNavigation.gotoChat).toHaveBeenCalledWith('chat-test'));
		expect(searchNavigationPort.open).not.toHaveBeenCalled();
	});

	it('unregistration cancels search before the close handoff finishes', async () => {
		installContext();
		const view = render(AppShell);
		await waitFor(() => expect(screen.getByTestId('workspace-root-stub')).toBeTruthy());
		screen.getByRole('button', { name: 'First search result' }).click();
		view.unmount();
		await Promise.resolve();
		expect(searchNavigationPort.open).not.toHaveBeenCalled();
		expect(searchNavigationPort.cancel).toHaveBeenCalled();
	});

	it('opens a ticket deep link after surface admission without selecting a chat', async () => {
		const workspace = installContext();
		const opened = deferred<void>();
		const openSingletonAsTab = vi.fn<WorkspaceCoordinator['openSingletonAsTab']>(
			() => opened.promise,
		);
		Object.assign(workspace, { openSingletonAsTab });
		const tickets = { select: vi.fn<TicketsController['select']>() } satisfies Pick<
			TicketsController,
			'select'
		>;
		testContext.current!.singletons = { tickets: () => tickets };
		page.url = new URL('http://localhost/?ticket=G-42');
		render(AppShell);
		await waitFor(() =>
			expect(openSingletonAsTab).toHaveBeenCalledWith('tickets', workspace.currentWindowId),
		);
		expect(tickets.select).not.toHaveBeenCalled();
		opened.resolve(undefined);
		await waitFor(() => expect(tickets.select).toHaveBeenCalledWith('G-42'));
		expect(chatNavigation.gotoChat).not.toHaveBeenCalled();
	});

	it('opens the Workflows library from the sidebar action', async () => {
		installContext();
		const workflows = testContext.current!.workflows as AppShellWorkflowWorkspaceStub;
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Show Workflows' }));

		await waitFor(() => expect(workflows.libraryOpen).toBe(true));
	});

	it('reports a failed Workflows library navigation', async () => {
		installContext();
		const workflows = testContext.current!.workflows as AppShellWorkflowWorkspaceStub;
		vi.spyOn(workflows, 'showLibrary').mockImplementationOnce(() => {
			throw new Error('Library unavailable');
		});
		const notifications = testContext.current!.notifications as {
			error: ReturnType<typeof vi.fn>;
		};
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Show Workflows' }));

		await waitFor(() =>
			expect(notifications.error).toHaveBeenCalledExactlyOnceWith('Library unavailable'),
		);
	});

	it('closes the mobile drawer when opening the Workflows library', async () => {
		const workspace = installContext();
		const workflows = testContext.current!.workflows as AppShellWorkflowWorkspaceStub;
		const appShell = testContext.current!.appShell as AppShellStore;
		appShell.sidebarOpen = true;
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		await screen.findByRole('dialog', { name: 'Chats' });

		await fireEvent.click(screen.getByRole('button', { name: 'Show Workflows' }));

		await waitFor(() => expect(workflows.libraryOpen).toBe(true));
		await waitFor(() => expect(appShell.sidebarOpen).toBe(false));
	});

	it('provides one shared draft store for the shell lifetime', () => {
		installContext();
		const view = render(AppShell);

		expect(chatDraftContext.set).toHaveBeenCalledOnce();
		const drafts = chatDraftContext.set.mock.calls[0]?.[0] as { destroy(): void };
		const destroy = vi.spyOn(drafts, 'destroy');

		view.unmount();
		expect(destroy).toHaveBeenCalledOnce();
	});

	it('hands desktop and mobile breakpoint changes to the workspace coordinator', async () => {
		const workspace = installContext();
		render(AppShell);

		await waitFor(() => expect(workspace.exitCalls).toBe(1));
		expect(screen.getByTestId('workspace-root-stub').getAttribute('data-mobile')).toBe('false');

		setViewportWidth(390);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		expect(screen.getByTestId('workspace-root-stub').getAttribute('data-mobile')).toBe('true');

		setViewportWidth(1_024);
		await waitFor(() => expect(workspace.exitCalls).toBe(2));
		expect(screen.getByTestId('workspace-root-stub').getAttribute('data-mobile')).toBe('false');
	});

	it('deduplicates same-breakpoint resizes and stops responding after teardown', async () => {
		const workspace = installContext();
		const view = render(AppShell);

		await waitFor(() => expect(workspace.exitCalls).toBe(1));
		setViewportWidth(1_200);
		await Promise.resolve();
		expect(workspace.exitCalls).toBe(1);

		setViewportWidth(390);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		setViewportWidth(600);
		await Promise.resolve();
		expect(workspace.enterCalls).toBe(1);

		view.unmount();
		setViewportWidth(1_024);
		await Promise.resolve();
		expect(workspace.exitCalls).toBe(1);
	});

	it('retries one failed transition against the current breakpoint', async () => {
		setViewportWidth(390, false);
		const workspace = installContext();
		const enter = vi
			.spyOn(workspace, 'enterMobilePresentation')
			.mockRejectedValueOnce(new Error('presentation failed'));

		render(AppShell);

		await waitFor(() => expect(enter).toHaveBeenCalledTimes(2));
		expect(workspace.isMobile).toBe(true);
	});

	it('stops after one failed breakpoint retry', async () => {
		setViewportWidth(390, false);
		const workspace = installContext();
		const enter = vi
			.spyOn(workspace, 'enterMobilePresentation')
			.mockRejectedValue(new Error('presentation failed'));

		render(AppShell);

		await waitFor(() => expect(enter).toHaveBeenCalledTimes(2));
		await new Promise((resolve) => window.setTimeout(resolve, 10));
		expect(enter).toHaveBeenCalledTimes(2);
	});

	it('cancels a failed transition retry after a rapid breakpoint reversal', async () => {
		const pending = deferred<void>();
		const workspace = installContext();
		const enter = vi
			.spyOn(workspace, 'enterMobilePresentation')
			.mockReturnValueOnce(pending.promise);
		render(AppShell);
		await waitFor(() => expect(workspace.exitCalls).toBe(1));

		setViewportWidth(390);
		await waitFor(() => expect(enter).toHaveBeenCalledOnce());
		setViewportWidth(600);
		await Promise.resolve();
		expect(enter).toHaveBeenCalledOnce();
		setViewportWidth(1_024);
		await waitFor(() => expect(workspace.exitCalls).toBe(2));
		pending.reject(new Error('superseded transition failed'));
		await new Promise((resolve) => window.setTimeout(resolve, 10));

		expect(enter).toHaveBeenCalledOnce();
		expect(workspace.isMobile).toBe(false);
	});

	it('cancels a failed transition retry on teardown', async () => {
		setViewportWidth(390, false);
		const pending = deferred<void>();
		const workspace = installContext();
		const enter = vi
			.spyOn(workspace, 'enterMobilePresentation')
			.mockReturnValueOnce(pending.promise);
		const view = render(AppShell);
		expect(enter).toHaveBeenCalledOnce();

		view.unmount();
		pending.reject(new Error('unmounted transition failed'));
		await new Promise((resolve) => window.setTimeout(resolve, 10));

		expect(enter).toHaveBeenCalledOnce();
	});

	it('loads the initial chat list independently of WebSocket connection state', async () => {
		installContext();
		const sessions = testContext.current?.sessions as {
			refreshChats: ReturnType<typeof vi.fn>;
		};

		render(AppShell);

		await waitFor(() => expect(sessions.refreshChats).toHaveBeenCalledOnce());
	});

	it.each([-1, 1])(
		'navigates through the real sidebar projection with offset %s',
		async (offset) => {
			const workspace = installContext([chat('above'), chat('selected'), chat('below')]);
			const sessions = testContext.current!.sessions as Pick<
				ChatSessionsStore,
				'setSelectedChatId'
			>;
			const navigation = testContext.current!.navigation as NavigationStore;
			const show = vi.spyOn(workspace, 'showChatInCurrentWindow');
			render(AppShell);
			await tick();
			sessions.setSelectedChatId('selected');
			if (offset === -1) navigation.requestNavigateChatAbove();
			else navigation.requestNavigateChatBelow();
			await waitFor(() => expect(show).toHaveBeenCalledWith(offset === -1 ? 'above' : 'below'));
		},
	);

	it('reprojects on a minute tick only with Activity grouping enabled', ({ onTestFinished }) => {
		const start = new Date('2026-01-03T12:00:00Z');
		vi.useFakeTimers({ now: start });
		const clock = new MinuteClockStore();
		onTestFinished(() => {
			clock.destroy();
			vi.useRealTimers();
		});
		const recent = chat('recent', { lastActivityAt: start.toISOString() });
		const aging = chat('aging', { lastActivityAt: '2026-01-01T12:03:00Z' });
		installContext([aging, recent]);
		testContext.current!.minuteClock = clock;
		const settings = testContext.current!.localSettings as AppShellLocalSettingsState;
		settings.sidebarGroupingFields = [{ field: 'activity', enabled: false }];
		settings.sidebarInactivityDuration = '2-days';
		const build = vi.spyOn(sidebarRows, 'buildSidebarChatListProjection');
		const order = createAppShellSidebarOrder();
		const { container } = render(ChatSummary, {
			props: {
				get session() {
					const entry = order.projection.rowModel.rows.findLast(
						(row) => row.type === 'chat',
					)!.chat;
					if ('run' in entry) throw new Error('Expected a chat');
					return entry;
				},
				variant: 'sidebar',
				chatItemLayout: 'single-line',
				showTimestamp: true,
				get currentTime() {
					return clock.currentTime;
				},
			},
		});
		const rebuildsOnNextMinute = () => {
			build.mockClear();
			flushSync(() => vi.advanceTimersByTime(60_000));
			return build.mock.calls.length;
		};
		const setActivityGrouping = (enabled: boolean) => {
			flushSync(() => {
				settings.sidebarGroupingFields[0].enabled = enabled;
			});
		};
		const sections = () =>
			order.projection.rowModel.rows
				.filter((row) => row.type === 'section-header')
				.map((row) => row.section);
		const badge = container.querySelector('[data-slot="sidebar-chat-timestamp-badge"]');
		const initial = order.projection;
		expect(initial.rowModel.visibleChatIds).toEqual(['aging', 'recent']);
		expect(build).toHaveBeenCalledOnce();
		for (let minute = 0; minute < 2; minute++) {
			expect(rebuildsOnNextMinute()).toBe(0);
			expect(badge?.textContent?.trim()).toBe(
				formatRelativeTimestamp(recent.lastActivityAt, new Date())!.label,
			);
			expect(order.projection).toBe(initial);
		}

		setActivityGrouping(true);
		expect(sections()).toEqual(['active']);
		expect(rebuildsOnNextMinute()).toBe(1);
		expect(sections()).toEqual(['active', 'inactive']);
		expect(order.projection.rowModel.visibleChatIds).toEqual(['recent', 'aging']);

		setActivityGrouping(false);
		const ungrouped = order.projection;
		expect(ungrouped.rowModel.visibleChatIds).toEqual(initial.rowModel.visibleChatIds);
		expect(rebuildsOnNextMinute()).toBe(0);
		expect(order.projection).toBe(ungrouped);
	});

	const allChatIds = ['root', 'idle', 'selected'];
	it.each([
		{
			when: 'without a search',
			query: '',
			nest: true,
			hideIdle: true,
			initialChatIds: ['root'],
			visibleChatIds: ['root', 'selected'],
			rebuilds: 1,
		},
		{
			when: 'during a search',
			query: 'idle',
			nest: true,
			hideIdle: true,
			initialChatIds: ['root', 'idle'],
			visibleChatIds: ['root', 'idle'],
			rebuilds: 0,
		},
		{
			when: 'while idle delegates are shown',
			query: '',
			nest: true,
			hideIdle: false,
			initialChatIds: allChatIds,
			visibleChatIds: allChatIds,
			rebuilds: 0,
		},
		{
			when: 'without nesting',
			query: '',
			nest: false,
			hideIdle: true,
			initialChatIds: allChatIds,
			visibleChatIds: allChatIds,
			rebuilds: 0,
		},
	])(
		'tracks selection for hidden idle delegates only $when',
		({ query, nest, hideIdle, initialChatIds, visibleChatIds, rebuilds }) => {
			const chats = [chat('root'), delegated('idle', 'root'), delegated('selected', 'root')];
			installContext(chats);
			const context = testContext.current!;
			const search = context.sidebarSearch as {
				activeQuery: string;
				filteredChats: ChatSessionRecord[];
			};
			search.activeQuery = query;
			search.filteredChats = query ? [chats[1]] : [];
			const selection = new AppShellSelectionState();
			Object.defineProperty(context.sessions, 'selectedChatId', {
				get: () => selection.selectedChatId,
			});
			const settings = context.localSettings as AppShellLocalSettingsState;
			settings.sidebarNestDelegatedChats = nest;
			settings.sidebarHideIdleDelegatedChats = hideIdle;
			const build = vi.spyOn(sidebarRows, 'buildSidebarChatListProjection');
			const order = createAppShellSidebarOrder();
			expect(order.projection.rowModel.visibleChatIds).toEqual(initialChatIds);
			build.mockClear();
			flushSync(() => {
				selection.selectedChatId = 'selected';
			});
			expect(order.projection.rowModel.visibleChatIds).toEqual(visibleChatIds);
			expect(build).toHaveBeenCalledTimes(rebuilds);
		},
	);

	it('uses the shared backdrop for the mobile drawer and preserves dismissal', async () => {
		const workspace = installContext();
		const appShell = testContext.current?.appShell as {
			sidebarOpen: boolean;
			setSidebarOpen: ReturnType<typeof vi.fn>;
		};
		appShell.sidebarOpen = true;
		setViewportWidth(390, false);
		const { container } = render(AppShell);

		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		const drawer = await screen.findByRole('dialog', { name: 'Chats' });
		expect(drawer.hasAttribute('data-mobile-sidebar-drawer')).toBe(true);
		const backdrop = container.querySelector<HTMLElement>('.transient-backdrop');
		if (!backdrop) throw new Error('Expected mobile sidebar backdrop');
		expect(backdrop.classList.contains('transient-backdrop')).toBe(true);

		await fireEvent.pointerDown(backdrop);
		await fireEvent.click(backdrop);
		await waitFor(() => expect(appShell.setSidebarOpen).toHaveBeenCalledWith(false));
		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Chats' })).toBeNull());
	});

	it('opens the mobile drawer through the main-inert handoff', async () => {
		const workspace = installContext();
		const transientLayers = testContext.current?.transientLayers as TransientLayerRegistry;
		const open = vi.spyOn(transientLayers, 'open');
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));

		await fireEvent.click(screen.getByRole('button', { name: 'Open chat drawer' }));

		const dialog = await screen.findByRole('dialog', { name: 'Chats' });
		expect(open).toHaveBeenCalledWith('main-inert', expect.any(Function));
		expect(transientLayers.hasPendingMainInert).toBe(false);
		expect(transientLayers.makesMainInert).toBe(true);
		expect(transientLayers.ownsTopModalTarget(dialog)).toBe(true);
	});

	it('releases only the closed drawer while its exit DOM is retained', async () => {
		const workspace = installContext();
		const appShell = testContext.current!.appShell as AppShellStore;
		const layers = testContext.current!.transientLayers as TransientLayerRegistry;
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		await fireEvent.click(screen.getByRole('button', { name: 'Open chat drawer' }));
		const drawer = await screen.findByRole('dialog', { name: 'Chats' });
		const setOpen = (open: boolean) => flushSync(() => appShell.setSidebarOpen(open));
		setOpen(false);
		expect(drawer.isConnected).toBe(true);
		expect(drawer.dataset.state).toBe('closed');
		expect(layers.makesMainInert).toBe(false);

		setOpen(true);
		await new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
		expect(layers.ownsTopModalTarget(drawer)).toBe(true);
		const other = document.createElement('button');
		document.body.append(other);
		const releaseOther = layers.register({
			id: 'synthetic-dialog', kind: 'application-dialog', modality: 'main-inert',
			isOpen: () => true, element: () => other, onEscape: () => false, restoreFocus: () => {},
		});
		try {
			setOpen(false);
			other.focus();
			await waitFor(() => expect(drawer.isConnected).toBe(false));
			expect(layers.makesMainInert).toBe(true);
			expect(layers.ownsTopModalTarget(other)).toBe(true);
			expect(document.activeElement).toBe(other);
			expect(appShell.requestComposerFocus).not.toHaveBeenCalled();
		} finally {
			releaseOther();
			other.remove();
		}
		expect(layers.makesMainInert).toBe(false);
	});

	it('resets the sidebar search dialog cluster when the mobile drawer closes', async () => {
		const workspace = installContext();
		const appShell = testContext.current?.appShell as AppShellStore;
		const sidebarSearch = testContext.current?.sidebarSearch as {
			resetDialogs: ReturnType<typeof vi.fn>;
		};
		appShell.sidebarOpen = true;
		setViewportWidth(390, false);
		render(AppShell);

		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		expect(sidebarSearch.resetDialogs).not.toHaveBeenCalled();

		appShell.sidebarOpen = false;
		await waitFor(() => expect(sidebarSearch.resetDialogs).toHaveBeenCalledOnce());
	});

	it('does not reset the sidebar search dialogs while on desktop', async () => {
		const workspace = installContext();
		const appShell = testContext.current?.appShell as AppShellStore;
		const sidebarSearch = testContext.current?.sidebarSearch as {
			resetDialogs: ReturnType<typeof vi.fn>;
		};
		setViewportWidth(1_024, false);
		render(AppShell);

		await waitFor(() => expect(workspace.exitCalls).toBe(1));
		appShell.sidebarOpen = true;
		appShell.sidebarOpen = false;
		expect(sidebarSearch.resetDialogs).not.toHaveBeenCalled();
	});

	it('contains mobile drawer focus, closes on registered Escape, and restores focus', async () => {
		const workspace = installContext();
		const appShell = testContext.current?.appShell as AppShellStore;
		const transientLayers = testContext.current?.transientLayers as TransientLayerRegistry;
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		const trigger = document.createElement('button');
		trigger.dataset.mobileSidebarFocusTrigger = '';
		trigger.textContent = 'Open chat drawer';
		document.body.append(trigger);
		trigger.focus();

		appShell.setSidebarOpen(true);
		const dialog = await screen.findByRole('dialog', { name: 'Chats' });
		await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
		expect(transientLayers.makesMainInert).toBe(true);

		trigger.focus();
		await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
		const focusedElement = document.activeElement;
		if (!(focusedElement instanceof HTMLElement)) {
			throw new Error('Expected mobile drawer to own focus');
		}
		const escapeEvent = new KeyboardEvent('keydown', {
			key: 'Escape',
			bubbles: true,
			cancelable: true,
		});
		expect(transientLayers.handleEscape(escapeEvent)).toBe(true);
		expect(escapeEvent.defaultPrevented).toBe(true);

		await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Chats' })).toBeNull());
		expect(transientLayers.makesMainInert).toBe(false);
		await waitFor(() => expect(document.activeElement).toBe(trigger));
		trigger.remove();
	});

	it('does not render the mobile drawer backdrop on desktop', async () => {
		const workspace = installContext();
		const appShell = testContext.current?.appShell as { sidebarOpen: boolean };
		appShell.sidebarOpen = true;
		render(AppShell);

		await waitFor(() => expect(workspace.exitCalls).toBe(1));
		expect(screen.queryByRole('dialog', { name: 'Chats' })).toBeNull();
	});

	it('keeps chat selection, routing, Chat presentation, and composer focus in AppShell', async () => {
		const workspace = installContext();
		const sessions = testContext.current?.sessions as {
			setSelectedChatId: ReturnType<typeof vi.fn>;
		};
		const appShell = testContext.current?.appShell as {
			requestComposerFocus: ReturnType<typeof vi.fn>;
			requestSidebarRecenterToSelected: ReturnType<typeof vi.fn>;
		};
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Select test chat' }));

		expect(sessions.setSelectedChatId).toHaveBeenCalledWith('chat-test');
		expect(chatNavigation.gotoChat).toHaveBeenCalledWith('chat-test');
		expect(workspace.showChatCalls).toBe(1);
		await waitFor(() => expect(appShell.requestComposerFocus).toHaveBeenCalledOnce());
		expect(appShell.requestSidebarRecenterToSelected).toHaveBeenCalledOnce();
		expect(chatNavigation.gotoChat).toHaveBeenCalledOnce();
	});

	it.each(['mouse', 'touch', 'pen', 'keyboard'])('scopes the early drawer request to mouse selection (%s)', async (modality) => {
		const workspace = installContext();
		const appShell = testContext.current!.appShell as AppShellStore;
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		await fireEvent.click(screen.getByRole('button', { name: 'Open chat drawer' }));
		const row = await screen.findByRole('button', { name: 'Select test chat' });
		const route = Promise.withResolvers<void>();
		chatNavigation.gotoChat.mockReturnValueOnce(route.promise);
		shortcuts.userInteractionGeneration = 4;
		if (modality === 'keyboard') await fireEvent.keyDown(row, { key: 'Enter' });
		else await fireEvent.pointerDown(row, { pointerType: modality });
		await fireEvent.click(row);
		shortcuts.userInteractionGeneration++;
		route.resolve();
		await waitFor(() => expect(appShell.requestComposerFocus).toHaveBeenCalledOnce());
		expect(appShell.composerFocusRequest.drawerSelection).toEqual(
			modality === 'mouse' ? { chatId: 'chat-test', userInteractionGeneration: 4 } : undefined,
		);
	});

	it.each(['resolve', 'reject'] as const)(
		'ignores pending chat placement %s after unmount',
		async (outcome) => {
			const workspace = installContext();
			const pending =
				Promise.withResolvers<Awaited<ReturnType<typeof workspace.showChatInCurrentWindow>>>();
			const place = workspace.showChatInCurrentWindow.bind(workspace);
			vi.spyOn(workspace, 'showChatInCurrentWindow').mockReturnValue(pending.promise);
			const appShell = testContext.current?.appShell as AppShellStore;
			const focus = vi.spyOn(appShell, 'requestComposerFocus');
			const sessions = testContext.current?.sessions as {
				setSelectedChatId: ReturnType<typeof vi.fn>;
			};
			const notifications = testContext.current?.notifications as {
				error: ReturnType<typeof vi.fn>;
			};
			const view = render(AppShell);
			await fireEvent.click(screen.getByRole('button', { name: 'Select test chat' }));
			view.unmount();
			sessions.setSelectedChatId.mockClear();
			if (outcome === 'resolve') pending.resolve(await place('chat-test'));
			else pending.reject(new Error('Late placement failure'));
			await pending.promise.catch(() => undefined);
			await Promise.resolve();
			expect(sessions.setSelectedChatId).not.toHaveBeenCalled();
			expect(chatNavigation.gotoChat).not.toHaveBeenCalled();
			expect(focus).not.toHaveBeenCalled();
			expect(notifications.error).not.toHaveBeenCalled();
		},
	);

	it.each([
		{ label: 'Chat', method: 'focusChat' },
		{ label: 'Files', method: 'focusMobileSingleton' },
		{ label: 'Git', method: 'focusMobileSingleton' },
		{ label: 'Terminal', method: 'focusMostRecentTerminalOrCreate' },
	] as const)('reports failed mobile $label navigation', async ({ label, method }) => {
		const workspace = installContext();
		workspace.isMobile = true;
		setViewportWidth(390, false);
		vi.spyOn(workspace, method).mockRejectedValue(new Error('Unable to focus view'));
		const notifications = testContext.current?.notifications as { error: ReturnType<typeof vi.fn> };
		render(AppShell);
		await fireEvent.click(screen.getByRole('button', { name: `Select ${label} tab` }));
		await waitFor(() =>
			expect(notifications.error).toHaveBeenCalledExactlyOnceWith('Unable to focus view'),
		);
	});

	it('reorders one mounted desktop chat list when its dock side changes', async () => {
		installContext();
		render(AppShell);
		const localSettings = testContext.current?.localSettings as AppShellLocalSettingsState;
		const chatList = document.querySelector<HTMLElement>('[data-workspace-chat-list]');
		const sidebarButton = screen.getByRole('button', { name: 'Select test chat' });
		expect(chatList?.classList.contains('order-first')).toBe(true);

		localSettings.chatListDock = 'right';

		await waitFor(() => expect(chatList?.classList.contains('order-last')).toBe(true));
		expect(document.querySelector('[data-workspace-chat-list]')).toBe(chatList);
		expect(screen.getByRole('button', { name: 'Select test chat' })).toBe(sidebarButton);
	});

	it('reveals and collapses an autohidden chat sidebar without moving workspace content', async () => {
		installContext();
		const localSettings = testContext.current?.localSettings as AppShellLocalSettingsState;
		localSettings.chatListAutohide = true;
		render(AppShell);

		const chatList = document.querySelector<HTMLElement>('[data-workspace-chat-list]');
		const panel = document.querySelector<HTMLElement>('[data-workspace-chat-list-panel]');
		const workspaceContent = document.querySelector<HTMLElement>('[data-workspace-content]');
		const revealTrigger = screen.getByRole('button', { name: 'Show chat sidebar' });
		expect(chatList?.style.width).toBe('0px');
		expect(chatList?.classList.contains('z-50')).toBe(true);
		expect(panel?.getAttribute('aria-hidden')).toBe('true');
		expect(panel?.hasAttribute('inert')).toBe(true);

		await fireEvent.pointerEnter(chatList as HTMLElement);
		await waitFor(() => expect(panel?.getAttribute('aria-hidden')).toBe('false'));
		expect(panel?.hasAttribute('inert')).toBe(false);
		expect(chatList?.style.width).toBe('0px');

		const sidebarButton = screen.getByRole('button', { name: 'Select test chat' });
		sidebarButton.focus();
		await fireEvent.pointerEnter(workspaceContent as HTMLElement);
		expect(panel?.getAttribute('aria-hidden')).toBe('false');
		await fireEvent.pointerDown(workspaceContent as HTMLElement);
		await waitFor(() => expect(panel?.getAttribute('aria-hidden')).toBe('true'));

		await fireEvent.click(revealTrigger);
		await waitFor(() => expect(panel?.getAttribute('aria-hidden')).toBe('false'));
		expect(document.activeElement).toBe(panel);
		await fireEvent.keyDown(panel as HTMLElement, { key: 'Escape' });
		await waitFor(() => expect(panel?.getAttribute('aria-hidden')).toBe('true'));
		expect(document.activeElement).toBe(revealTrigger);

		hoverMediaQuery.setMatches(false);
		await waitFor(() => expect(panel?.getAttribute('aria-hidden')).toBe('false'));
		expect(screen.queryByRole('button', { name: 'Show chat sidebar' })).toBeNull();
		expect(chatList?.style.width).toBe('320px');
	});

	it.each([
		{ dock: 'left' as const, edgeClass: 'start-0', hiddenClass: '-translate-x-full' },
		{ dock: 'right' as const, edgeClass: 'end-0', hiddenClass: 'translate-x-full' },
	])(
		'places the autohide trigger and hidden panel on the $dock edge',
		({ dock, edgeClass, hiddenClass }) => {
			installContext();
			const localSettings = testContext.current?.localSettings as AppShellLocalSettingsState;
			localSettings.chatListAutohide = true;
			localSettings.chatListDock = dock;
			render(AppShell);

			const trigger = screen.getByRole('button', { name: 'Show chat sidebar' });
			const panel = document.querySelector<HTMLElement>('[data-workspace-chat-list-panel]');
			expect(trigger.classList.contains(edgeClass)).toBe(true);
			expect(panel?.classList.contains(hiddenClass)).toBe(true);
		},
	);

	it('hides and restores the desktop chat list for window fullscreen', async () => {
		const workspace = installContext();
		await workspace.enterWindowFullscreen('window-main');
		render(AppShell);

		await waitFor(() =>
			expect(
				document.querySelector('[data-workspace-chat-list]')?.getAttribute('aria-hidden'),
			).toBe('true'),
		);

		await workspace.exitWindowFullscreen('window-main');
		await waitFor(() =>
			expect(
				document.querySelector('[data-workspace-chat-list]')?.getAttribute('aria-hidden'),
			).toBe('false'),
		);
	});

	it.each(['left', 'right'] as const)(
		'retains an interactive %s sidebar during multi-window fullscreen',
		async (dock) => {
			const workspace = installContext();
			const localSettings = testContext.current?.localSettings as AppShellLocalSettingsState;
			localSettings.fullscreenCoversSidebar = false;
			localSettings.chatListDock = dock;
			render(AppShell);
			const chatList = document.querySelector<HTMLElement>('[data-workspace-chat-list]');
			const panel = document.querySelector<HTMLElement>('[data-workspace-chat-list-panel]');
			const selectChat = screen.getByRole('button', { name: 'Select test chat' });

			await workspace.enterWindowFullscreen('window-main');
			await tick();
			await waitFor(() => expect(chatList?.getAttribute('aria-hidden')).toBe('false'));
			expect(workspace.windowCount).toBe(2);
			expect(chatList?.style.width).toBe('320px');
			expect(chatList?.inert).toBe(false);
			expect(panel?.inert).toBe(false);
			expect(chatList?.classList.contains(dock === 'left' ? 'order-first' : 'order-last')).toBe(
				true,
			);
			selectChat.focus();
			expect(document.activeElement).toBe(selectChat);
			await fireEvent.click(selectChat);
			expect(workspace.showChatCalls).toBe(1);
			expect(workspace.layout.snapshot.fullscreenWindowId).toBe('window-main');

			localSettings.sidebarWidth = 360;
			await waitFor(() => expect(chatList?.style.width).toBe('360px'));
			localSettings.fullscreenCoversSidebar = true;
			await waitFor(() => expect(chatList?.getAttribute('aria-hidden')).toBe('true'));
			expect(chatList?.inert).toBe(true);
			expect(chatList?.style.width).toBe('0px');
			localSettings.fullscreenCoversSidebar = false;
			await waitFor(() => expect(chatList?.getAttribute('aria-hidden')).toBe('false'));
			await workspace.exitWindowFullscreen('window-main');
			expect(document.querySelector('[data-workspace-chat-list]')).toBe(chatList);
			expect(screen.getByRole('button', { name: 'Select test chat' })).toBe(selectChat);
		},
	);

	it('always covers the sidebar when only one workspace window remains', async () => {
		const workspace = installContext();
		const localSettings = testContext.current?.localSettings as AppShellLocalSettingsState;
		localSettings.fullscreenCoversSidebar = false;
		workspace.layout.publish(
			workspace.layout.revision,
			reduceWorkspaceLayout(workspace.layout.snapshot, [
				{ type: 'close-window', windowId: 'window-files' },
			]),
		);
		expect(workspace.windowCount).toBe(1);
		render(AppShell);
		const chatList = document.querySelector<HTMLElement>('[data-workspace-chat-list]');
		await workspace.enterWindowFullscreen('window-main');
		await waitFor(() => expect(chatList?.getAttribute('aria-hidden')).toBe('true'));
		expect(chatList?.style.width).toBe('0px');
		expect(chatList?.inert).toBe(true);
		await workspace.exitWindowFullscreen('window-main');
		await waitFor(() => expect(chatList?.getAttribute('aria-hidden')).toBe('false'));
		expect(chatList?.style.width).toBe('320px');
	});

	it.each([true, false])(
		'auto-hide overrides fullscreen sidebar coverage with hover capability %s',
		async (hoverCapable) => {
			hoverMediaQuery.setMatches(hoverCapable);
			const workspace = installContext();
			const localSettings = testContext.current?.localSettings as AppShellLocalSettingsState;
			localSettings.fullscreenCoversSidebar = false;
			localSettings.chatListAutohide = true;
			render(AppShell);
			await workspace.enterWindowFullscreen('window-main');
			const chatList = document.querySelector<HTMLElement>('[data-workspace-chat-list]');
			await waitFor(() => expect(chatList?.getAttribute('aria-hidden')).toBe('true'));
			expect(chatList?.style.width).toBe('0px');
			expect(chatList?.inert).toBe(true);
			expect(screen.queryByRole('button', { name: 'Show chat sidebar' })).toBeNull();
			localSettings.chatListAutohide = false;
			await waitFor(() => expect(chatList?.getAttribute('aria-hidden')).toBe('false'));
			expect(localSettings.fullscreenCoversSidebar).toBe(false);
			expect(chatList?.style.width).toBe('320px');
		},
	);

	it.each(kindCases)(
		'shows the phone tab bar with $kind active: $phoneNavigation',
		({ kind, phoneNavigation }) => {
			const workspace = installContext();
			const mobile = snapshotWithActivePhoneSurface(
				workspace.layout.snapshot,
				surfaceOfKind(kind),
			);
			workspace.layout.publish(workspace.layout.revision, mobile);
			workspace.isMobile = true;
			setViewportWidth(390, false);

			render(AppShell);
			expect(Boolean(screen.queryByTestId('bottom-tab-bar-stub'))).toBe(
				phoneNavigation === 'tab-bar',
			);
		},
	);

	it.each([
		{ kind: 'git', label: 'Git' },
		{ kind: 'files', label: 'Files' },
	] as const)(
		'keeps $label in the persistent mobile navigation and marks it active',
		async ({ kind, label }) => {
			const workspace = installContext();
			const mobile = reduceWorkspaceLayout(workspace.layout.snapshot, [
				...(workspace.layout.surface(`singleton:${kind}`)
					? []
					: [
							{
								type: 'register-surface' as const,
								surface: portableSingletonDescriptor(kind),
							},
						]),
				{
					type: 'set-mobile-presentation',
					activeId: `singleton:${kind}`,
					returnStack: [],
				},
			]);
			workspace.layout.publish(workspace.layout.revision, mobile);
			workspace.isMobile = true;
			setViewportWidth(390, false);

			render(AppShell);
			const bottomBar = screen.getByTestId('bottom-tab-bar-stub');
			expect(bottomBar.getAttribute('data-active-item')).toBe(kind);
			expect(bottomBar.getAttribute('data-extras')).toBe('');
			const settings = testContext.current!.localSettings as AppShellLocalSettingsState;
			settings.mobileNavigationExtras = ['terminal', 'browser'];
			await tick();
			expect(bottomBar.getAttribute('data-extras')).toBe('terminal browser');
			await fireEvent.click(screen.getByRole('button', { name: `Select ${label} tab` }));
			expect(workspace.focusedMobileSingletons).toContain(kind);
		},
	);

	it.each(['git', 'files'] as const)(
		'keeps the %s layout and active tab when opening and closing the Workflows library',
		async (kind) => {
			const workspace = installContext();
			const workflows = testContext.current!.workflows as AppShellWorkflowWorkspaceStub;
			const settings = testContext.current!.localSettings as AppShellLocalSettingsState;
			const mobile = reduceWorkspaceLayout(workspace.layout.snapshot, [
				...(workspace.layout.surface(`singleton:${kind}`)
					? []
					: [
							{
								type: 'register-surface' as const,
								surface: portableSingletonDescriptor(kind),
							},
						]),
				{
					type: 'set-mobile-presentation',
					activeId: `singleton:${kind}`,
					returnStack: [],
				},
			]);
			workspace.layout.publish(workspace.layout.revision, mobile);
			workspace.isMobile = true;
			setViewportWidth(390, false);
			render(AppShell);
			const navigation = [
				vi.spyOn(workspace, 'focusChat'),
				vi.spyOn(workspace, 'focusMobileSingleton'),
				vi.spyOn(workspace, 'focusMostRecentTerminalOrCreate'),
			];

			const bottomBar = screen.getByTestId('bottom-tab-bar-stub');
			expect(bottomBar.getAttribute('data-active-item')).toBe(kind);
			expect(screen.queryByRole('button', { name: 'Select Workflows tab' })).toBeNull();
			settings.mobileNavigationExtras = ['workflows'];
			await tick();
			const initialLayout = workspace.layout.snapshot;
			await fireEvent.click(screen.getByRole('button', { name: 'Select Workflows tab' }));
			await waitFor(() => expect(workflows.libraryOpen).toBe(true));
			expect(workspace.layout.snapshot).toEqual(initialLayout);
			expect(bottomBar.getAttribute('data-active-item')).toBe(kind);

			workflows.closeLibrary();
			await waitFor(() => expect(workflows.libraryOpen).toBe(false));
			expect(workspace.layout.snapshot).toEqual(initialLayout);
			expect(bottomBar.getAttribute('data-active-item')).toBe(kind);
			for (const navigate of navigation) expect(navigate).not.toHaveBeenCalled();
		},
	);

	it('keeps Terminal in the mobile navigation only while a terminal session exists', async () => {
		const workspace = installContext();
		workspace.isMobile = true;
		setViewportWidth(390, false);
		const settings = testContext.current!.localSettings as AppShellLocalSettingsState;
		const terminals = testContext.current!.terminals as AppShellTerminalsState;
		settings.mobileNavigationExtras = ['browser'];
		render(AppShell);
		const bottomBar = screen.getByTestId('bottom-tab-bar-stub');
		expect(bottomBar.getAttribute('data-extras')).toBe('browser');

		terminals.orderedSessions = [
			{
				metadata: {
					terminalId: 'terminal-1',
					displaySequence: 1,
					title: null,
					initialWorkingDirectory: '/workspace/project',
					processStatus: 'running',
					attachmentStatus: 'attached',
					createdAt: '2026-08-31T00:00:00.000Z',
					exitCode: null,
					latestOutputSequence: 0,
				},
				attachmentState: 'attached',
				runtimeState: 'ready',
				runtimeError: null,
				runtimeErrorRequiresPageReload: false,
				lastReceivedSequence: 0,
				replayTruncatedAt: null,
			},
		];
		await tick();
		expect(bottomBar.getAttribute('data-extras')).toBe('terminal browser');
		expect(settings.mobileNavigationExtras).toEqual(['browser']);

		terminals.orderedSessions = [];
		await tick();
		expect(bottomBar.getAttribute('data-extras')).toBe('browser');
	});

	it('projects shared order and pin state from accepted session lists', async () => {
		const chatId = '1700000000000001';
		const runId = '1700000000000002';
		installContext([chat(chatId)]);
		const sessions = unifiedSessions();
		sessions.workflowRuns = [sidebarRun({ runId })];
		sessions.sidebarOrder = [runId, chatId];
		const order = createAppShellSidebarOrder();
		onTestFinished(() => order.destroy());
		expect(order.orders.normal).toEqual([runId, chatId]);

		sessions.sidebarOrder = [chatId, runId];
		await tick();
		expect(order.orders.normal).toEqual([chatId, runId]);

		sessions.workflowRuns = [sidebarRun({ runId, isPinned: true })];
		sessions.sidebarOrder = [runId, chatId];
		await tick();
		expect(order.orders.pinned).toEqual([runId]);
		expect(order.projection.rowModel.rows[0]).toMatchObject({ isPinned: true });
		expect(order.orders.normal).toEqual([chatId]);
	});

	it.each([true, false])(
		'holds manual placement until the shared order refresh succeeds (%s)',
		async (success) => {
			installContext([chat('new'), chat('other')]);
			const sessions = unifiedSessions();
			sessions.workflowRuns = [sidebarRun()];
			sessions.sidebarOrder = ['run-a', 'other'];
			const pending = Promise.withResolvers<boolean>();
			sessions.refreshOrderSnapshot.mockReturnValueOnce(pending.promise);
			vi.spyOn(chatApi, 'reorderChat').mockResolvedValue({
				success: true,
				chatId: 'new',
				orderGroup: 'normal',
				changed: true,
			});
			const order = createAppShellSidebarOrder();
			onTestFinished(() => order.destroy());
			const keys = () => order.projection.rowModel.rows.map((row) => row.key);
			expect(keys()).toEqual(['chat:new', 'run:run-a', 'chat:other']);
			const move = order.moveAdjacent({ list: 'normal', chatId: 'new', offset: 1 });
			expect(move).not.toBeNull();
			order.submit(move!);
			await waitFor(() => expect(sessions.refreshOrderSnapshot).toHaveBeenCalledOnce());
			expect(order.hasPendingMove).toBe(true);
			expect(keys()).toEqual(['run:run-a', 'chat:new', 'chat:other']);
			if (success) sessions.sidebarOrder = ['run-a', 'new', 'other'];
			pending.resolve(success);
			await waitFor(() => expect(order.recoveryRequired || !order.busy).toBe(true));
			expect(order.recoveryRequired).toBe(!success);
			expect(order.hasPendingMove).toBe(!success);
			expect(keys()).toEqual(['run:run-a', 'chat:new', 'chat:other']);
		},
	);
	it('provides workflow controls backed by the shared chat session roster', async () => {
		installContext();
		const sessions = unifiedSessions();
		sessions.workflowRuns = [sidebarRun()];
		sessions.sidebarOrder = ['run-a'];
		render(AppShell);
		const controls = await screen.findByTestId('sidebar-workflow-controls');
		expect(controls.dataset.runIds).toBe('run-a');
		await fireEvent.click(screen.getByRole('button', { name: 'Refresh unified sidebar' }));
		expect(sessions.quietRefreshChats).toHaveBeenCalledOnce();
	});

	it('passes list failure state and dedicated retry to the sidebar', async () => {
		installContext();
		const sessions = unifiedSessions();
		sessions.chatListStatus = 'error';
		sessions.chatListError = 'Workflow storage unavailable';
		render(AppShell);
		const status = await screen.findByTestId('sidebar-list-state');
		expect(status.dataset.status).toBe('error');
		expect(status.dataset.error).toBe('Workflow storage unavailable');
		await waitFor(() => expect(sessions.refreshChats).toHaveBeenCalledOnce());
		sessions.refreshChats.mockClear();
		await fireEvent.click(screen.getByRole('button', { name: 'Retry chat list' }));
		expect(sessions.retryChatList).toHaveBeenCalledOnce();
		expect(sessions.refreshChats).not.toHaveBeenCalled();
	});

	it('opens a workflow run surface from sidebar controls', async () => {
		const workspace = installContext();
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Open run run-a' }));

		await waitFor(() =>
			expect(workspace.openedWorkflowSurfaces).toEqual([
				{ surface: workflowRunSurface('run-a'), windowId: undefined },
			]),
		);
	});

	it('opens a workflow run from the search dialog callback', async () => {
		const workspace = installContext();
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Workflow search result' }));

		await waitFor(() =>
			expect(workspace.openedWorkflowSurfaces).toEqual([
				{ surface: workflowRunSurface('run-a'), windowId: undefined },
			]),
		);
	});

	it('passes the active workflow run selection into the sidebar projection', async () => {
		const workspace = installContext();
		const sessions = unifiedSessions();
		sessions.workflowRuns = [sidebarRun()];
		sessions.sidebarOrder = ['run-a'];
		workspace.layout.publish(
			workspace.layout.revision,
			reduceWorkspaceLayout(workspace.layout.snapshot, [
				{
					type: 'register-surface',
					surface: workflowRunSurface('run-a'),
					windowId: CANONICAL_WINDOW_ID,
				},
				{
					type: 'activate-window-tab',
					windowId: CANONICAL_WINDOW_ID,
					surfaceId: 'workflow-run:run-a',
				},
			]),
		);
		render(AppShell);

		await waitFor(() =>
			expect(screen.getByTestId('sidebar-projection').dataset.selectedWorkflowKeys).toContain(
				'run:run-a',
			),
		);
	});

	it('reports a failed workflow run open', async () => {
		const workspace = installContext();
		vi.spyOn(workspace, 'openWorkflowSurface').mockRejectedValue(new Error('Run unavailable'));
		const notifications = testContext.current!.notifications as { error: ReturnType<typeof vi.fn> };
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Open run run-a' }));

		await waitFor(() =>
			expect(notifications.error).toHaveBeenCalledExactlyOnceWith('Run unavailable'),
		);
	});

	it('closes the mobile drawer before opening a workflow run', async () => {
		const workspace = installContext();
		const openWorkflowSurface = vi.spyOn(workspace, 'openWorkflowSurface');
		const appShell = testContext.current!.appShell as AppShellStore;
		appShell.sidebarOpen = true;
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		await screen.findByRole('dialog', { name: 'Chats' });

		await fireEvent.click(screen.getByRole('button', { name: 'Open run run-a' }));

		await waitFor(() => expect(openWorkflowSurface).toHaveBeenCalledTimes(1));
		expect(openWorkflowSurface).toHaveBeenCalledWith(workflowRunSurface('run-a'));
		expect(appShell.setSidebarOpen).toHaveBeenCalledWith(false);
		expect(appShell.sidebarOpen).toBe(false);
		const closeOrder = vi.mocked(appShell.setSidebarOpen).mock.invocationCallOrder;
		expect(Math.max(...closeOrder)).toBeLessThan(openWorkflowSurface.mock.invocationCallOrder[0]);
		expect(workspace.openedWorkflowSurfaces).toEqual([
			{ surface: workflowRunSurface('run-a'), windowId: undefined },
		]);
	});

	it('ignores a workflow run open when the owner epoch changes during the mobile close', async () => {
		const workspace = installContext();
		const workflows = testContext.current!.workflows as AppShellWorkflowWorkspaceStub;
		const appShell = testContext.current!.appShell as AppShellStore;
		appShell.sidebarOpen = true;
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		await screen.findByRole('dialog', { name: 'Chats' });

		screen.getByRole('button', { name: 'Open run run-a' }).click();
		workflows.ownerEpoch += 1;
		await tick();
		await Promise.resolve();

		expect(workspace.openedWorkflowSurfaces).toHaveLength(0);
	});

	it('selects a linked workflow chat in the current window', async () => {
		const workspace = installContext();
		render(AppShell);

		await fireEvent.click(screen.getByRole('button', { name: 'Open workflow chat' }));

		await waitFor(() => expect(workspace.showChatCalls).toBe(1));
		expect(chatNavigation.gotoChat).toHaveBeenCalledWith('chat-test');
	});

	it('closes the mobile drawer when selecting a linked workflow chat', async () => {
		const workspace = installContext();
		const appShell = testContext.current!.appShell as AppShellStore;
		appShell.sidebarOpen = true;
		setViewportWidth(390, false);
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		await screen.findByRole('dialog', { name: 'Chats' });

		await fireEvent.click(screen.getByRole('button', { name: 'Open workflow chat' }));

		await waitFor(() => expect(appShell.setSidebarOpen).toHaveBeenCalledWith(false));
		await waitFor(() => expect(chatNavigation.gotoChat).toHaveBeenCalledWith('chat-test'));
	});

	it.each(['pageshow', 'visibilitychange', 'orientationchange', 'visualViewport'] as const)(
		'switches from unfolded landscape to mobile front panel on %s',
		async (trigger) => {
			setViewportWidth(951, false);
			vi.stubGlobal('innerHeight', 620);
			const viewport = stubVisualViewport({ width: 951, height: 620 });
			const workspace = installContext();
			render(AppShell);
			await waitFor(() => expect(workspace.exitCalls).toBe(1));
			expect(screen.queryByTestId('bottom-tab-bar-stub')).toBeNull();

			if (trigger !== 'visualViewport') setViewportWidth(382, false);
			vi.stubGlobal('innerHeight', 618);
			Object.assign(viewport, { width: 382, height: 618 });
			if (trigger === 'visibilitychange') {
				vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
				document.dispatchEvent(new Event('visibilitychange'));
			} else if (trigger === 'visualViewport') {
				viewport.dispatchEvent(new Event('resize'));
			} else {
				window.dispatchEvent(new Event(trigger));
			}

			await waitFor(() => expect(workspace.enterCalls).toBe(1));
			await waitFor(() => expect(screen.getByTestId('bottom-tab-bar-stub')).toBeTruthy());
		},
	);

	it('keeps BottomTabBar mounted and clears shell transform when folding from inner portrait to front panel', async () => {
		setViewportWidth(669, false);
		vi.stubGlobal('innerHeight', 902);
		hoverMediaQuery.setMatches(false);
		const viewport = stubVisualViewport({ width: 585, height: 902, offsetLeft: 84 });
		const workspace = installContext();
		render(AppShell);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		await waitFor(() => expect(screen.getByTestId('bottom-tab-bar-stub')).toBeTruthy());
		await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
		await waitFor(() =>
			expect(document.documentElement.style.getPropertyValue('--app-shell-transform')).toBe(
				'translate3d(84px, 0px, 0)',
			),
		);

		setViewportWidth(382, false);
		vi.stubGlobal('innerHeight', 618);
		Object.assign(viewport, { width: 382, height: 618, offsetLeft: 0, offsetTop: 0 });
		viewport.dispatchEvent(new Event('resize'));
		await new Promise<void>((resolve) =>
			requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
		);
		await tick();

		expect(document.documentElement.style.getPropertyValue('--app-shell-transform')).toBe('');
		expect(document.documentElement.style.getPropertyValue('--app-height')).toBe('');
		expect(document.documentElement.style.getPropertyValue('--app-width')).toBe('');
		expect(screen.getByTestId('bottom-tab-bar-stub')).toBeTruthy();
	});

	it('renders the standalone top inset strip outside the shell, keeps right-docked content flush, and subtracts left offset in the mobile drawer', async () => {
		const workspace = installContext();
		const settings = testContext.current!.localSettings as AppShellLocalSettingsState;
		const { container } = render(AppShell);
		const strip = container.querySelector('.app-standalone-top-inset');
		const shell = container.querySelector('.app-shell')!;
		const chatList = container.querySelector('[data-workspace-chat-list]')!;
		const workspaceContent = container.querySelector('[data-workspace-content]')!;

		expect(strip).not.toBeNull();
		expect(shell.contains(strip)).toBe(false);
		expect(shell.classList.contains('pb-safe')).toBe(false);
		expect(chatList.classList.contains('overflow-visible')).toBe(true);
		expect(workspaceContent.classList.contains('any-pointer-coarse:me-3')).toBe(false);

		settings.chatListDock = 'right';
		await waitFor(() => expect(chatList.classList.contains('order-last')).toBe(true));
		expect(workspaceContent.classList.contains('any-pointer-coarse:me-3')).toBe(false);

		const appShell = testContext.current!.appShell as AppShellStore;
		appShell.sidebarOpen = true;
		setViewportWidth(390);
		await waitFor(() => expect(workspace.enterCalls).toBe(1));
		const drawer = await screen.findByRole('dialog', { name: 'Chats' });
		expect(drawer.classList).toContain('h-[var(--app-shell-height,100dvh)]');
		expect(drawer.classList).toContain('pt-[var(--app-top-inset,0px)]');
		expect(drawer.classList).not.toContain('pb-[env(safe-area-inset-bottom,0px)]');
		expect(drawer.classList).not.toContain('pb-safe');
		expect(drawer.classList).toContain(
			'pl-[max(0px,calc(env(safe-area-inset-left,0px)-var(--app-viewport-offset-left,0px)))]',
		);
	});

	it('fits the shell on focused accessory bar occlusion without adding desktop bottom safe-area padding', async () => {
		setViewportWidth(1_024, false);
		vi.stubGlobal('innerHeight', 1024);
		const viewport = stubVisualViewport({ width: 1024, height: 1024 });
		const textarea = document.createElement('textarea');
		document.body.appendChild(textarea);
		onTestFinished(() => {
			textarea.blur();
			textarea.remove();
		});

		installContext();
		const { container } = render(AppShell);
		const shell = container.querySelector('.app-shell')!;
		expect(shell.classList.contains('pb-safe')).toBe(false);

		textarea.focus();
		Object.assign(viewport, { height: 969, offsetTop: 55 });
		viewport.dispatchEvent(new Event('resize'));

		await waitFor(() =>
			expect(document.documentElement.style.getPropertyValue('--app-height')).toBe('969px'),
		);
		expect(document.documentElement.style.getPropertyValue('--app-shell-height')).toBe('969px');
		expect(document.documentElement.style.getPropertyValue('--app-shell-transform')).toBe(
			'translate3d(0px, 55px, 0)',
		);
		expect(shell.classList.contains('pb-safe')).toBe(false);
	});
});
