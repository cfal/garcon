import { describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import type { WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import { AppShellChatNavigationController } from '../app-shell-chat-navigation-controller.svelte.js';
import {
	reduceFocusedConversationRoute,
	type FocusedConversationTarget,
	type FocusedConversationRouteSyncState,
} from '../app-shell-chat-navigation.js';

function deferred<T>() {
	let resolve!: (value: T | PromiseLike<T>) => void;
	let reject!: (reason?: unknown) => void;
	const promise = new Promise<T>((nextResolve, nextReject) => {
		resolve = nextResolve;
		reject = nextReject;
	});
	return { promise, resolve, reject };
}

function createHarness() {
	let routeChatId: string | undefined = 'chat-b';
	let selectedChatId: string | null = 'chat-b';
	let isLoadingChats = false;
	let currentWindowId = 'window-main' as WorkspaceWindowId;
	let focusedChatId: string | null = 'chat-b';
	const chats = new Set(['chat-a', 'chat-b', 'chat-c']);
	const showChat = vi.fn<(chatId: string) => Promise<unknown>>(async (chatId) => {
		focusedChatId = chatId;
	});
	const navigateToChat = vi.fn<(chatId: string) => Promise<void>>(async () => undefined);
	const navigateToBareRoute = vi.fn<() => Promise<void>>(async () => undefined);
	const requestComposerFocus = vi.fn();
	const requestSidebarRecenter = vi.fn();
	const reportOpenError = vi.fn();
	const reportDeleteError = vi.fn();
	const controller = new AppShellChatNavigationController({
		get routeChatId() {
			return routeChatId;
		},
		get selectedChatId() {
			return selectedChatId;
		},
		get isLoadingChats() {
			return isLoadingChats;
		},
		get currentWindowId() {
			return currentWindowId;
		},
		get focusedChatId() {
			return focusedChatId;
		},
		hasChat: (chatId) => chats.has(chatId),
		showChatInCurrentWindow: showChat,
		setSelectedChatId: (chatId) => {
			selectedChatId = chatId;
		},
		navigateToChat,
		navigateToBareRoute,
		requestComposerFocus,
		requestSidebarRecenter,
		reportOpenError,
		reportDeleteError,
	});

	return {
		controller,
		chats,
		showChat,
		navigateToChat,
		navigateToBareRoute,
		requestComposerFocus,
		requestSidebarRecenter,
		reportOpenError,
		reportDeleteError,
		get routeChatId() {
			return routeChatId;
		},
		get selectedChatId() {
			return selectedChatId;
		},
		setSelectedChatId(chatId: string | null) {
			selectedChatId = chatId;
		},
		setRouteChatId(chatId: string | undefined) {
			routeChatId = chatId;
		},
		setLoadingChats(loading: boolean) {
			isLoadingChats = loading;
		},
		setCurrentWindowId(windowId: WorkspaceWindowId) {
			currentWindowId = windowId;
		},
		setFocusedChatId(chatId: string | null) {
			focusedChatId = chatId;
		},
	};
}

describe('AppShellChatNavigationController', () => {
	it.each(['resolve', 'reject'] as const)(
		'ignores placement %s after teardown',
		async (outcome) => {
			const harness = createHarness();
			const placement = Promise.withResolvers<unknown>();
			harness.showChat.mockReturnValueOnce(placement.promise);
			const selecting = harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });
			harness.setFocusedChatId('chat-a');
			harness.controller.destroy();
			if (outcome === 'resolve') placement.resolve(undefined);
			else placement.reject(new Error('Placement failed'));
			await selecting;
			expect(harness.selectedChatId).toBe('chat-b');
			expect(harness.navigateToChat).not.toHaveBeenCalled();
			expect(harness.requestComposerFocus).not.toHaveBeenCalled();
			expect(harness.requestSidebarRecenter).not.toHaveBeenCalled();
			expect(harness.reportOpenError).not.toHaveBeenCalled();
			expect(harness.controller.pendingChatTarget).toBeNull();
			expect(harness.controller.pendingWindowId).toBeNull();
		},
	);

	it('drops queued navigation and focus after teardown without cancelling an issued route', async () => {
		const harness = createHarness();
		const navigation = Promise.withResolvers<void>();
		harness.navigateToChat.mockReturnValueOnce(navigation.promise);
		const first = harness.controller.synchronizeFocusedChat('chat-a');
		await Promise.resolve();
		expect(harness.navigateToChat).toHaveBeenCalledExactlyOnceWith('chat-a');
		const second = harness.controller.synchronizeFocusedChat('chat-c');
		harness.controller.destroy();
		navigation.resolve();
		await Promise.all([first, second]);
		expect(harness.navigateToChat).toHaveBeenCalledTimes(1);
		expect(harness.requestSidebarRecenter).not.toHaveBeenCalled();
	});

	it.each(['resolve', 'reject'] as const)(
		'ignores deletion cleanup %s after teardown',
		async (outcome) => {
			const harness = createHarness();
			const cleanup = Promise.withResolvers<void>();
			const deleting = harness.controller.reconcileDeletedChat({
				chatId: 'chat-b',
				wasSelected: true,
				neighborId: 'chat-a',
				removeLocal: () => harness.setSelectedChatId(null),
				clearPresentation: () => cleanup.promise,
			});
			harness.controller.destroy();
			if (outcome === 'resolve') cleanup.resolve();
			else cleanup.reject(new Error('Cleanup failed'));
			await deleting;
			expect(harness.selectedChatId).toBeNull();
			expect(harness.showChat).not.toHaveBeenCalled();
			expect(harness.navigateToBareRoute).not.toHaveBeenCalled();
			expect(harness.reportDeleteError).not.toHaveBeenCalled();
		},
	);

	it('rejects further work after teardown', async () => {
		const harness = createHarness();
		harness.controller.destroy();
		harness.controller.handleRouteChat(null);
		harness.controller.handleRouteChat('chat-a');
		await harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });
		await harness.controller.synchronizeFocusedChat('chat-c');
		const removeLocal = vi.fn();
		const clearPresentation = vi.fn(async () => {});
		await harness.controller.reconcileDeletedChat({
			chatId: 'chat-b',
			wasSelected: true,
			neighborId: null,
			removeLocal,
			clearPresentation,
		});
		expect(harness.selectedChatId).toBe('chat-b');
		expect(harness.showChat).not.toHaveBeenCalled();
		expect(harness.navigateToChat).not.toHaveBeenCalled();
		expect(removeLocal).not.toHaveBeenCalled();
		expect(clearPresentation).not.toHaveBeenCalled();
	});

	it('consumes a focused-window route echo without placing it into a newly focused window', async () => {
		const harness = createHarness();
		const navigation = deferred<void>();
		harness.navigateToChat.mockImplementationOnce(() => navigation.promise);

		const synchronizing = harness.controller.synchronizeFocusedChat('chat-a');
		expect(harness.selectedChatId).toBe('chat-a');
		expect(harness.controller.pendingChatTarget).toBe('chat-a');

		navigation.resolve();
		await Promise.resolve();
		harness.setRouteChatId('chat-a');
		harness.controller.handleRouteChat('chat-a');
		expect(harness.showChat).not.toHaveBeenCalled();

		await synchronizing;
		expect(harness.controller.pendingChatTarget).toBeNull();
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
	});

	it('places and recenters an external route target in the current window', async () => {
		const harness = createHarness();
		harness.controller.handleRouteChat('chat-a');

		expect(harness.showChat).toHaveBeenCalledWith('chat-a');
		await vi.waitFor(() => expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce());
	});

	it('finishes explicit navigation when placement reuses the same Chat in another window', async () => {
		const harness = createHarness();
		const placement = deferred<unknown>();
		harness.showChat.mockImplementationOnce(() => placement.promise);

		const selecting = harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });
		expect(harness.controller.pendingWindowId).toBe('window-main');
		harness.setCurrentWindowId('window-existing');
		harness.setFocusedChatId('chat-a');

		const pendingDecision = reduceFocusedConversationRoute(
			{ routeKey: '/chat/chat-b', targetKey: 'chat:chat-b' },
			{
				routeKey: '/chat/chat-b',
				target: { kind: 'chat', chatId: 'chat-a' },
				routeChatId: 'chat-b',
				routeRunId: null,
				routeIsInternal: false,
				internalRouteKey: null,
				pendingChatTarget: harness.controller.pendingChatTarget,
				externalRoutePending: false,
				runRouteReady: true,
			},
		);
		expect(pendingDecision.target).toBeNull();

		placement.resolve(undefined);
		await selecting;

		expect(harness.selectedChatId).toBe('chat-a');
		expect(harness.navigateToChat).toHaveBeenCalledWith('chat-a');
		expect(harness.requestComposerFocus).toHaveBeenCalledOnce();
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
	});

	it('finishes the newest focused-window route last', async () => {
		const harness = createHarness();
		const firstNavigation = deferred<void>();
		harness.navigateToChat.mockImplementation(async (chatId) => {
			if (chatId === 'chat-a') await firstNavigation.promise;
			harness.setRouteChatId(chatId);
		});

		const first = harness.controller.synchronizeFocusedChat('chat-a');
		expect(harness.controller.pendingWindowId).toBe('window-main');
		await Promise.resolve();
		expect(harness.navigateToChat).toHaveBeenCalledOnce();

		harness.setCurrentWindowId('window-other');
		const second = harness.controller.synchronizeFocusedChat('chat-b');
		expect(harness.selectedChatId).toBe('chat-b');
		expect(harness.navigateToChat).toHaveBeenCalledTimes(1);

		firstNavigation.resolve();
		await Promise.all([first, second]);
		expect(harness.navigateToChat.mock.calls.map(([chatId]) => chatId)).toEqual([
			'chat-a',
			'chat-b',
		]);
		expect(harness.routeChatId).toBe('chat-b');
		expect(harness.selectedChatId).toBe('chat-b');
		expect(harness.requestComposerFocus).not.toHaveBeenCalled();
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
	});

	it('requests composer focus and sidebar recenter for explicit Chat placement', async () => {
		const harness = createHarness();

		await harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });

		expect(harness.requestComposerFocus).toHaveBeenCalledOnce();
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
	});

	it('cancels pending Chat selection when the route becomes bare', async () => {
		const harness = createHarness();
		const placement = deferred<unknown>();
		harness.showChat.mockImplementationOnce(() => placement.promise);

		const selecting = harness.controller.showChatInCurrentWindow('chat-c', { navigate: true });
		harness.controller.handleRouteChat(null);
		expect(harness.selectedChatId).toBeNull();
		expect(harness.controller.pendingChatTarget).toBeNull();

		placement.resolve(undefined);
		await selecting;
		expect(harness.navigateToChat).not.toHaveBeenCalled();
		expect(harness.requestComposerFocus).not.toHaveBeenCalled();
		expect(harness.requestSidebarRecenter).not.toHaveBeenCalled();
	});

	it('does not select a chat deleted while its workspace placement is pending', async () => {
		const harness = createHarness();
		const placement = deferred<unknown>();
		harness.showChat.mockImplementationOnce(() => placement.promise);

		const selecting = harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });
		harness.chats.delete('chat-a');
		harness.setFocusedChatId('chat-a');
		placement.resolve(undefined);
		await selecting;

		expect(harness.selectedChatId).toBe('chat-b');
		expect(harness.navigateToChat).not.toHaveBeenCalled();
	});

	it('does not let deletion fallback replace a newer chat selection', async () => {
		const harness = createHarness();
		harness.setSelectedChatId('chat-a');
		const clearPresentation = deferred<void>();
		const newerPlacement = deferred<unknown>();
		harness.showChat.mockImplementation((chatId) =>
			chatId === 'chat-b' ? newerPlacement.promise : Promise.resolve(),
		);
		const deleting = harness.controller.reconcileDeletedChat({
			chatId: 'chat-a',
			wasSelected: true,
			neighborId: 'chat-c',
			removeLocal: () => {
				harness.chats.delete('chat-a');
				harness.setSelectedChatId(null);
			},
			clearPresentation: () => clearPresentation.promise,
		});

		const selecting = harness.controller.showChatInCurrentWindow('chat-b', { navigate: true });
		clearPresentation.resolve();
		await deleting;
		expect(harness.showChat).toHaveBeenCalledTimes(1);
		expect(harness.showChat).toHaveBeenCalledWith('chat-b');
		expect(harness.navigateToBareRoute).not.toHaveBeenCalled();

		harness.setFocusedChatId('chat-b');
		newerPlacement.resolve(undefined);
		await selecting;
		expect(harness.selectedChatId).toBe('chat-b');
	});

	it('reports presentation cleanup failure and still exits a deleted selected chat route', async () => {
		const harness = createHarness();
		harness.setSelectedChatId('chat-a');
		const error = new Error('Failed to clear deleted chat');

		await harness.controller.reconcileDeletedChat({
			chatId: 'chat-a',
			wasSelected: true,
			neighborId: null,
			removeLocal: () => {
				harness.chats.delete('chat-a');
				harness.setSelectedChatId(null);
			},
			clearPresentation: () => Promise.reject(error),
		});

		expect(harness.reportDeleteError).toHaveBeenCalledWith(error);
		expect(harness.navigateToBareRoute).toHaveBeenCalledOnce();
		expect(harness.selectedChatId).toBeNull();
	});

	it('registers a workflow run route echo during navigation and consumes it once', async () => {
		const harness = createHarness();
		let seenDuringNavigate: boolean | null = null;
		const navigate = vi.fn(async (runId: string) => {
			seenDuringNavigate = harness.controller.consumeWorkflowRunRouteEcho(runId);
		});

		await harness.controller.synchronizeFocusedWorkflowRun('run-1', navigate);

		expect(navigate).toHaveBeenCalledExactlyOnceWith('run-1');
		expect(seenDuringNavigate).toBe(true);
		expect(harness.controller.consumeWorkflowRunRouteEcho('run-1')).toBe(false);
		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
		expect(harness.navigateToChat).not.toHaveBeenCalled();
	});

	it('skips superseded queued workflow run routes and finishes the newest last', async () => {
		const harness = createHarness();
		const firstNavigation = deferred<void>();
		const navigate = vi.fn(async (runId: string) => {
			if (runId === 'run-a') await firstNavigation.promise;
		});

		const first = harness.controller.synchronizeFocusedWorkflowRun('run-a', navigate);
		await vi.waitFor(() => expect(navigate).toHaveBeenCalledTimes(1));
		expect(harness.controller.pendingWorkflowRunTarget).toBe('run-a');

		const second = harness.controller.synchronizeFocusedWorkflowRun('run-b', navigate);
		const third = harness.controller.synchronizeFocusedWorkflowRun('run-c', navigate);
		expect(harness.controller.pendingWorkflowRunTarget).toBe('run-c');
		expect(navigate).toHaveBeenCalledTimes(1);

		firstNavigation.resolve();
		await Promise.all([first, second, third]);

		expect(navigate.mock.calls.map(([runId]) => runId)).toEqual(['run-a', 'run-c']);
		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
	});

	it('lets a workflow run selection supersede an in-flight chat placement', async () => {
		const harness = createHarness();
		const placement = deferred<unknown>();
		harness.showChat.mockImplementationOnce(() => placement.promise);

		const selecting = harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });
		const navigateRun = vi.fn(async () => undefined);
		const syncing = harness.controller.synchronizeFocusedWorkflowRun('run-a', navigateRun);

		expect(harness.controller.pendingChatTarget).toBeNull();
		expect(harness.controller.pendingWorkflowRunTarget).toBe('run-a');

		harness.setFocusedChatId(null);
		placement.resolve(undefined);
		await Promise.all([selecting, syncing]);

		expect(harness.navigateToChat).not.toHaveBeenCalled();
		expect(harness.selectedChatId).toBe('chat-b');
		expect(navigateRun).toHaveBeenCalledExactlyOnceWith('run-a');
	});

	it('lets a chat selection clear and supersede an in-flight workflow run route sync', async () => {
		const harness = createHarness();
		const runNavigation = deferred<void>();
		const navigateRun = vi.fn(() => runNavigation.promise);
		const runSync = harness.controller.synchronizeFocusedWorkflowRun('run-a', navigateRun);
		await vi.waitFor(() => expect(navigateRun).toHaveBeenCalledOnce());

		const selecting = harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });
		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();

		runNavigation.resolve();
		await Promise.all([runSync, selecting]);

		expect(harness.navigateToChat).toHaveBeenCalledExactlyOnceWith('chat-a');
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
	});

	it('cancels pending chat navigation when an external workflow run route arrives', async () => {
		const harness = createHarness();
		const placement = deferred<unknown>();
		harness.showChat.mockImplementationOnce(() => placement.promise);

		const selecting = harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });
		harness.controller.beginExternalWorkflowRunRoute();
		expect(harness.controller.pendingChatTarget).toBeNull();
		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();

		harness.setFocusedChatId('chat-a');
		placement.resolve(undefined);
		await selecting;

		expect(harness.navigateToChat).not.toHaveBeenCalled();
	});

	it('vacates a removed run route only after earlier run navigations settle', async () => {
		const harness = createHarness();
		const firstNavigation = deferred<void>();
		const navigateRun = vi.fn((runId: string) =>
			runId === 'run-a' ? firstNavigation.promise : Promise.resolve(),
		);
		const first = harness.controller.synchronizeFocusedWorkflowRun('run-a', navigateRun);
		await vi.waitFor(() => expect(navigateRun).toHaveBeenCalledOnce());
		const queued = harness.controller.synchronizeFocusedWorkflowRun('run-b', navigateRun);
		expect(harness.controller.pendingWorkflowRunTarget).toBe('run-b');

		const vacating = harness.controller.vacateWorkflowRunRoute();
		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();
		await tick();
		expect(harness.navigateToBareRoute).not.toHaveBeenCalled();

		firstNavigation.resolve();
		await Promise.all([first, queued, vacating]);

		expect(navigateRun.mock.calls.map(([runId]) => runId)).toEqual(['run-a']);
		expect(harness.navigateToBareRoute).toHaveBeenCalledOnce();
		expect(harness.requestSidebarRecenter).not.toHaveBeenCalled();
	});

	it('drops a run route vacation superseded by a newer chat selection', async () => {
		const harness = createHarness();
		const firstNavigation = deferred<void>();
		const navigateRun = vi.fn(() => firstNavigation.promise);
		const first = harness.controller.synchronizeFocusedWorkflowRun('run-a', navigateRun);
		await vi.waitFor(() => expect(navigateRun).toHaveBeenCalledOnce());
		const vacating = harness.controller.vacateWorkflowRunRoute();
		const selecting = harness.controller.showChatInCurrentWindow('chat-a', { navigate: true });

		firstNavigation.resolve();
		await Promise.all([first, vacating, selecting]);

		expect(harness.navigateToBareRoute).not.toHaveBeenCalled();
		expect(harness.navigateToChat).toHaveBeenCalledExactlyOnceWith('chat-a');
	});

	it('reports a failed run route vacation', async () => {
		const harness = createHarness();
		const failure = new Error('Bare route failed');
		harness.navigateToBareRoute.mockRejectedValueOnce(failure);

		await harness.controller.vacateWorkflowRunRoute();

		expect(harness.reportOpenError).toHaveBeenCalledExactlyOnceWith(failure);
	});

	it('ignores a delayed stale bare arrival so a queued newer run navigates without stale restore', async () => {
		const harness = createHarness();
		const bareNavigation = deferred<void>();
		harness.navigateToBareRoute.mockReturnValueOnce(bareNavigation.promise);
		const vacating = harness.controller.vacateWorkflowRunRoute();
		await vi.waitFor(() => expect(harness.navigateToBareRoute).toHaveBeenCalledOnce());
		expect(harness.controller.hasInternalRouteEcho({ chatId: null, runId: null })).toBe(true);
		expect(harness.controller.hasInternalRouteEcho({ chatId: undefined, runId: null })).toBe(
			false,
		);

		const navigateRun = vi.fn(async () => undefined);
		const syncingRun = harness.controller.synchronizeFocusedWorkflowRun('run-b', navigateRun);
		expect(harness.controller.suppressBareRoute).toBe(true);

		harness.controller.handleRouteChat(null);

		expect(harness.controller.suppressBareRoute).toBe(true);
		expect(harness.controller.pendingWorkflowRunTarget).toBe('run-b');
		expect(harness.controller.pendingInternalRouteKey).toBe('run:run-b');
		expect(harness.selectedChatId).toBe('chat-b');

		bareNavigation.resolve();
		await Promise.all([vacating, syncingRun]);

		expect(navigateRun).toHaveBeenCalledExactlyOnceWith('run-b');
		expect(harness.navigateToChat).not.toHaveBeenCalled();
		expect(harness.showChat).not.toHaveBeenCalled();
		expect(harness.controller.suppressBareRoute).toBe(false);
		expect(harness.controller.hasInternalRouteEcho({ chatId: null, runId: null })).toBe(false);
	});

	it('holds auxiliary presentation during a non-stale bare vacation and releases after settle', async () => {
		const harness = createHarness();
		const bareNavigation = deferred<void>();
		harness.navigateToBareRoute.mockReturnValueOnce(bareNavigation.promise);
		const vacating = harness.controller.vacateWorkflowRunRoute({ holdPresentation: true });
		await vi.waitFor(() => expect(harness.navigateToBareRoute).toHaveBeenCalledOnce());

		expect(harness.controller.suppressBareRoute).toBe(true);
		expect(harness.controller.hasInternalRouteEcho({ chatId: null, runId: null })).toBe(true);
		harness.controller.handleRouteChat(null);
		expect(harness.selectedChatId).toBe('chat-b');

		bareNavigation.resolve();
		await vacating;

		expect(harness.controller.suppressBareRoute).toBe(false);
		expect(harness.controller.hasInternalRouteEcho({ chatId: null, runId: null })).toBe(false);
		harness.controller.handleRouteChat(null);
		expect(harness.selectedChatId).toBeNull();
	});

	it('preserves normal non-stale bare and external bare route handling', async () => {
		const harness = createHarness();
		const bareNavigation = deferred<void>();
		harness.navigateToBareRoute.mockReturnValueOnce(bareNavigation.promise);
		const vacating = harness.controller.vacateWorkflowRunRoute();
		await vi.waitFor(() => expect(harness.navigateToBareRoute).toHaveBeenCalledOnce());

		expect(harness.controller.suppressBareRoute).toBe(false);
		harness.controller.handleRouteChat(null);
		expect(harness.selectedChatId).toBeNull();
		expect(harness.controller.suppressBareRoute).toBe(false);

		bareNavigation.resolve();
		await vacating;

		expect(harness.controller.hasInternalRouteEcho({ chatId: null, runId: null })).toBe(false);
		harness.setSelectedChatId('chat-a');
		harness.controller.handleRouteChat(null);
		expect(harness.selectedChatId).toBeNull();

		const syncingRun = harness.controller.synchronizeFocusedWorkflowRun(
			'run-b',
			vi.fn(async () => undefined),
		);
		expect(harness.controller.pendingWorkflowRunTarget).toBe('run-b');
		harness.controller.handleRouteChat(null);
		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();
		await syncingRun;
	});

	it('cleans up bare suppression after failure and drops stale vacation errors', async () => {
		const harness = createHarness();
		const failure = new Error('Hold vacation failed');
		harness.navigateToBareRoute.mockRejectedValueOnce(failure);

		await harness.controller.vacateWorkflowRunRoute({ holdPresentation: true });

		expect(harness.reportOpenError).toHaveBeenCalledExactlyOnceWith(failure);
		expect(harness.controller.suppressBareRoute).toBe(false);
		expect(harness.controller.hasInternalRouteEcho({ chatId: null, runId: null })).toBe(false);

		const bareNavigation = deferred<void>();
		harness.navigateToBareRoute.mockReturnValueOnce(bareNavigation.promise);
		const vacating = harness.controller.vacateWorkflowRunRoute({ holdPresentation: true });
		await vi.waitFor(() => expect(harness.navigateToBareRoute).toHaveBeenCalledTimes(2));
		const navigateRun = vi.fn(async () => undefined);
		const syncingRun = harness.controller.synchronizeFocusedWorkflowRun('run-b', navigateRun);
		expect(harness.controller.suppressBareRoute).toBe(true);

		bareNavigation.reject(new Error('Stale bare failed'));
		await Promise.all([vacating, syncingRun]);

		expect(harness.reportOpenError).toHaveBeenCalledTimes(1);
		expect(navigateRun).toHaveBeenCalledExactlyOnceWith('run-b');
		expect(harness.controller.suppressBareRoute).toBe(false);
		expect(harness.controller.hasInternalRouteEcho({ chatId: null, runId: null })).toBe(false);
	});

	it('reports current run route errors', async () => {
		const harness = createHarness();
		const failure = new Error('Run route failed');
		await harness.controller.synchronizeFocusedWorkflowRun('run-a', async () => {
			throw failure;
		});
		expect(harness.reportOpenError).toHaveBeenCalledExactlyOnceWith(failure);
		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();
	});

	it('drops run route errors from superseded navigations', async () => {
		const harness = createHarness();
		const staleFailure = new Error('Stale run route failed');
		const late = deferred<void>();
		const slow = harness.controller.synchronizeFocusedWorkflowRun('run-old', () => late.promise);
		await vi.waitFor(() => expect(harness.controller.pendingWorkflowRunTarget).toBe('run-old'));

		const newer = harness.controller.synchronizeFocusedWorkflowRun(
			'run-new',
			async () => undefined,
		);
		late.reject(staleFailure);
		await Promise.all([slow, newer]);

		expect(harness.reportOpenError).not.toHaveBeenCalled();
		expect(harness.requestSidebarRecenter).toHaveBeenCalledOnce();
	});

	it('drops pending workflow run sync and echoes on teardown', async () => {
		const harness = createHarness();
		const navigation = deferred<void>();
		const navigate = vi.fn(() => navigation.promise);
		const syncing = harness.controller.synchronizeFocusedWorkflowRun('run-a', navigate);
		await vi.waitFor(() => expect(navigate).toHaveBeenCalledOnce());
		expect(harness.controller.pendingWorkflowRunTarget).toBe('run-a');

		harness.controller.destroy();
		navigation.resolve();
		await syncing;

		expect(harness.controller.pendingWorkflowRunTarget).toBeNull();
		expect(harness.controller.consumeWorkflowRunRouteEcho('run-a')).toBe(false);
		expect(harness.requestSidebarRecenter).not.toHaveBeenCalled();
		expect(harness.reportOpenError).not.toHaveBeenCalled();
		await harness.controller.synchronizeFocusedWorkflowRun('run-b', navigate);
		expect(navigate).toHaveBeenCalledOnce();
	});

	it('keeps chat and run echoes distinct in the shared echo store', async () => {
		const runHarness = createHarness();
		const runRoute = deferred<void>();
		const navigateRun = vi.fn(() => runRoute.promise);
		const syncingRun = runHarness.controller.synchronizeFocusedWorkflowRun('same-id', navigateRun);
		await vi.waitFor(() => expect(navigateRun).toHaveBeenCalledOnce());

		runHarness.controller.handleRouteChat('same-id');
		expect(runHarness.showChat).toHaveBeenCalledWith('same-id');
		expect(runHarness.controller.consumeWorkflowRunRouteEcho('same-id')).toBe(true);
		runRoute.resolve();
		await syncingRun;
		runHarness.controller.destroy();

		const chatHarness = createHarness();
		const chatRoute = deferred<void>();
		chatHarness.navigateToChat.mockReturnValueOnce(chatRoute.promise);
		const syncingChat = chatHarness.controller.synchronizeFocusedChat('chat-a');
		await vi.waitFor(() => expect(chatHarness.navigateToChat).toHaveBeenCalledOnce());

		expect(chatHarness.controller.consumeWorkflowRunRouteEcho('chat-a')).toBe(false);
		chatHarness.showChat.mockClear();
		chatHarness.controller.handleRouteChat('chat-a');
		expect(chatHarness.showChat).not.toHaveBeenCalled();
		chatRoute.resolve();
		await syncingChat;
		chatHarness.controller.destroy();
	});

	it('completes A after B even when B deferred navigation resolves after A was refocused', async () => {
		const harness = createHarness();
		const controller = harness.controller;
		const url: { key: string; chatId: string | undefined; runId: string | null } = {
			key: '/chat/chat-a',
			chatId: 'chat-a',
			runId: null,
		};
		harness.setRouteChatId('chat-a');
		const committedUrls: string[] = [];
		const inFlight: Promise<void>[] = [];
		let bEchoConsumed = false;
		let state: FocusedConversationRouteSyncState = { routeKey: null, targetKey: null };

		const stepFocus = (target: FocusedConversationTarget) => {
			const decision = reduceFocusedConversationRoute(state, {
				routeKey: url.key,
				target,
				routeChatId: url.chatId,
				routeRunId: url.runId,
				routeIsInternal: controller.hasInternalRouteEcho({ chatId: url.chatId, runId: url.runId }),
				internalRouteKey: controller.pendingInternalRouteKey,
				pendingChatTarget: controller.pendingChatTarget,
				externalRoutePending: false,
				runRouteReady: true,
			});
			state = decision.state;
			const next = decision.target;
			if (!next) return;
			if (next.kind === 'chat') {
				inFlight.push(controller.synchronizeFocusedChat(next.chatId));
			} else {
				inFlight.push(
					controller.synchronizeFocusedWorkflowRun(next.runId, async (runId) => {
						await deferredRun.promise;
						url.key = `/?workflowRun=${runId}`;
						url.chatId = undefined;
						url.runId = runId;
						harness.setRouteChatId(undefined);
						committedUrls.push(url.key);
						bEchoConsumed = controller.consumeWorkflowRunRouteEcho(runId);
						stepFocus({ kind: 'chat', chatId: 'chat-a' });
					}),
				);
			}
		};

		const deferredRun = deferred<void>();
		harness.navigateToChat.mockImplementation(async (chatId) => {
			url.key = `/chat/${chatId}`;
			url.chatId = chatId;
			url.runId = null;
			harness.setRouteChatId(chatId);
			committedUrls.push(url.key);
			controller.handleRouteChat(chatId);
		});

		stepFocus({ kind: 'chat', chatId: 'chat-a' });
		expect(state.targetKey).toBe('chat:chat-a');

		stepFocus({ kind: 'run', runId: 'run-b' });
		await vi.waitFor(() => expect(controller.pendingInternalRouteKey).toBe('run:run-b'));
		stepFocus({ kind: 'run', runId: 'run-b' });

		const backToA = reduceFocusedConversationRoute(state, {
			routeKey: url.key,
			target: { kind: 'chat', chatId: 'chat-a' },
			routeChatId: url.chatId,
			routeRunId: url.runId,
			routeIsInternal: controller.hasInternalRouteEcho({ chatId: url.chatId, runId: url.runId }),
			internalRouteKey: controller.pendingInternalRouteKey,
			pendingChatTarget: controller.pendingChatTarget,
			externalRoutePending: false,
			runRouteReady: true,
		});
		expect(backToA.target).toEqual({ kind: 'chat', chatId: 'chat-a' });
		state = backToA.state;
		inFlight.push(controller.synchronizeFocusedChat('chat-a'));

		deferredRun.resolve();
		await Promise.all(inFlight);

		expect(committedUrls).toEqual(['/?workflowRun=run-b', '/chat/chat-a']);
		expect(url.key).toBe('/chat/chat-a');
		expect(bEchoConsumed).toBe(true);
		expect(harness.navigateToChat).toHaveBeenCalledExactlyOnceWith('chat-a');
		expect(harness.showChat).not.toHaveBeenCalled();
		expect(controller.pendingInternalRouteKey).toBeNull();
		expect(controller.pendingChatTarget).toBeNull();
		controller.destroy();
	});

	it('exposes non-destructive internal echo lookup and clears pending internal keys on external routes', async () => {
		const harness = createHarness();
		const deferredRoute = deferred<void>();
		const pending = harness.controller.synchronizeFocusedWorkflowRun(
			'run-x',
			() => deferredRoute.promise,
		);
		await vi.waitFor(() =>
			expect(harness.controller.hasInternalRouteEcho({ chatId: undefined, runId: 'run-x' })).toBe(
				true,
			),
		);

		expect(harness.controller.hasInternalRouteEcho({ chatId: undefined, runId: 'run-x' })).toBe(
			true,
		);
		expect(harness.controller.hasInternalRouteEcho({ chatId: 'run-x', runId: null })).toBe(false);
		expect(harness.controller.consumeWorkflowRunRouteEcho('run-x')).toBe(true);

		expect(harness.controller.pendingInternalRouteKey).toBe('run:run-x');
		harness.controller.beginExternalWorkflowRunRoute();
		expect(harness.controller.pendingInternalRouteKey).toBeNull();

		deferredRoute.resolve();
		await pending;
		expect(harness.controller.pendingInternalRouteKey).toBeNull();
		harness.controller.destroy();
	});

	it('keeps a consumed run echo classified internal until tick cleanup in route-effect order', async () => {
		const harness = createHarness();
		const controller = harness.controller;
		const gate = deferred<void>();
		const syncing = controller.synchronizeFocusedWorkflowRun('run-b', () => gate.promise);
		await vi.waitFor(() =>
			expect(controller.hasInternalRouteEcho({ chatId: undefined, runId: 'run-b' })).toBe(true),
		);

		expect(controller.consumeWorkflowRunRouteEcho('run-b')).toBe(true);
		expect(controller.consumeWorkflowRunRouteEcho('run-b')).toBe(false);
		const stillInternal = controller.hasInternalRouteEcho({
			chatId: undefined,
			runId: 'run-b',
		});
		expect(stillInternal).toBe(true);

		const decision = reduceFocusedConversationRoute(
			{ routeKey: '/chat/chat-a', targetKey: 'chat:chat-a' },
			{
				routeKey: '/?workflowRun=run-b',
				target: { kind: 'run', runId: 'run-c' },
				routeChatId: undefined,
				routeRunId: 'run-b',
				routeIsInternal: stillInternal,
				internalRouteKey: controller.pendingInternalRouteKey,
				pendingChatTarget: controller.pendingChatTarget,
				externalRoutePending: false,
				runRouteReady: true,
			},
		);
		expect(decision.target).toEqual({ kind: 'run', runId: 'run-c' });

		gate.resolve();
		await syncing;
		await tick();
		expect(controller.hasInternalRouteEcho({ chatId: undefined, runId: 'run-b' })).toBe(false);
		expect(controller.consumeWorkflowRunRouteEcho('run-b')).toBe(false);
		controller.destroy();
	});

	it('keeps a consumed chat echo classified internal until tick cleanup', async () => {
		const harness = createHarness();
		const controller = harness.controller;
		const gate = deferred<void>();
		harness.navigateToChat.mockReturnValueOnce(gate.promise);
		const syncing = controller.synchronizeFocusedChat('chat-x');
		await vi.waitFor(() => expect(harness.navigateToChat).toHaveBeenCalledOnce());

		controller.handleRouteChat('chat-x');
		expect(harness.showChat).not.toHaveBeenCalled();
		expect(controller.hasInternalRouteEcho({ chatId: 'chat-x', runId: null })).toBe(true);

		gate.resolve();
		await syncing;
		await tick();
		expect(controller.hasInternalRouteEcho({ chatId: 'chat-x', runId: null })).toBe(false);
		controller.destroy();
	});
});
