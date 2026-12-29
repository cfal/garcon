import { ConversationCommandsRegistry } from '$lib/app/conversation-commands.svelte.js';
import { LOCAL_STORAGE_KEYS } from '$lib/utils/local-persistence.js';
import * as workspaceRouter from '$lib/events/workspace-router.js';
import { makeRemoteSettingsSnapshot } from '$lib/stores/__tests__/remote-settings-snapshot-fixture.js';
import { ChatProcessingReconciler } from '$lib/chat/sync/chat-processing-reconciler.svelte.js';
import { ReadReceiptOutboxStore } from '$lib/chat/sessions/read-receipt-outbox.svelte.js';
import { BrowserTabRegistry } from '$lib/browser/tabs/browser-tab-registry.svelte.js';
import { FileImageCache } from '$lib/files/images/file-image-cache.svelte.js';
import { FileSessionRegistry } from '$lib/files/sessions/file-session-registry.svelte.js';
import { TerminalRegistry } from '$lib/terminal/sessions/terminal-registry.svelte.js';
import { GhCapabilityStore } from '$lib/git/pull-requests/gh-capability.svelte.js';
import { SidebarProjectCollapseStore } from '$lib/sidebar/projects/sidebar-project-collapse.svelte.js';
import { SidebarSearchStore } from '$lib/sidebar/search/sidebar-search-store.svelte.js';
import { WorkspaceLayoutPersistence } from '$lib/workspace/workspace-layout-persistence.js';
import { TerminalClientIdentity } from '$lib/workspace/terminal-client-identity.svelte.js';
import { MinuteClockStore } from '$lib/stores/minute-clock.svelte.js';
import { RemoteSettingsStore } from '$lib/stores/remote-settings.svelte.js';
import { AppShellStore } from '$lib/stores/app-shell.svelte.js';
import { BrowserNotificationsRouter } from '$lib/events/browser-notifications-router.js';
import { TranscriptSearchStatusController } from '$lib/events/transcript-search-status-controller.js';
import { ApiProvidersStore } from '$lib/api-providers/api-providers-store.svelte.js';
import { WorkflowWorkspace } from '$lib/workflows/workflow-workspace.svelte.js';
import { BrowserNotificationCoordinator } from '$lib/notifications/browser-notification-coordinator.js';
import { BrowserNotificationService } from '$lib/notifications/browser-notifications.js';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { ModelCatalogStore } from '$lib/agents/model-catalog-store.svelte.js';
import { flushSync, mount, unmount } from 'svelte';
import { cleanup, render } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { ConversationEvents } from '$lib/chat/sync/conversation-events.js';
import { AuthStore } from '$lib/stores/auth.svelte.js';
import { LocalSettingsStore } from '$lib/stores/local-settings.svelte.js';
import { WsConnection } from '$lib/ws/connection.svelte.js';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { ChatReconnectCoordinator } from '$lib/chat/sync/reconnect-coordinator.svelte.js';
import { chatEntry } from '$lib/app/__tests__/fixtures.js';
import WorkspaceBootHarness from './WorkspaceBootHarness.svelte';

let auth: AuthStore;
let settings: LocalSettingsStore;

afterEach(() => {
	cleanup();
	settings.destroy();
	localStorage.removeItem(LOCAL_STORAGE_KEYS.localSettings);
	localStorage.removeItem(LOCAL_STORAGE_KEYS.workspaceLayout);
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

beforeEach(() => {
	vi.stubGlobal('fetch', vi.fn(() => new Promise<Response>(() => {})));
	auth = new AuthStore();
	auth.authDisabled = true;
	auth.availability = 'active';
	settings = new LocalSettingsStore();
});

function boot() {
	return render(WorkspaceBootHarness, {
		auth, settings, visible: true, terminalPresentation: null, editorPresentation: null,
	});
}

function mountDirectly() {
	const view = mount(WorkspaceBootHarness, {
		target: document.body,
		props: { auth, settings, visible: true, terminalPresentation: null, editorPresentation: null },
	});
	flushSync();
	return view;
}

it.each([
	[1280, 'visible'], [390, 'visible'], [1280, 'hidden'], [390, 'hidden'],
] as const)('registers the router before both connects at width %i when %s', async (width, visibility) => {
	vi.stubGlobal('innerWidth', width);
	vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(visibility);
	const registered = vi.spyOn(ConversationEvents.prototype, 'mount');
	const connect = vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const view = boot();
	expect(registered).toHaveBeenCalledBefore(connect);
	await view.rerender({ visible: false });
	await view.rerender({ visible: true });
	expect(connect).toHaveBeenCalledTimes(2);
	expect(registered.mock.invocationCallOrder[1]).toBeLessThan(connect.mock.invocationCallOrder[1]);
});

it('flushes before processing reconciliation and saves pending rows at teardown', () => {
	const socket = openPushFixture();
	const applied = vi.spyOn(ChatTranscriptCache.prototype, 'applyMessages');
	const processing = vi.spyOn(ChatSessionsStore.prototype, 'applyProcessingEvent');
	const chatId = 'boot-order';
	const send = (ordinal: number) => socket.send({
		type: 'chat-messages', chatId, transcriptViewId: 'view', firstOrdinal: ordinal, lastOrdinal: ordinal,
		messages: [{ ordinal, message: {
			type: 'assistant-message', timestamp: '2026-01-01T00:00:00.000Z', content: String(ordinal),
		} }],
		resendCandidates: [],
	});
	try {
		const view = mountDirectly();
		socket.open();
		send(1);
		socket.send({ type: 'chat-processing-updated', chatId, phase: 'running' });
		expect(applied).toHaveBeenCalledBefore(processing);
		send(2);
		expect(applied).toHaveBeenCalledOnce();
		void unmount(view);
		expect(new ChatTranscriptCache({ limit: 10 }).hydrate(chatId)?.lastOrdinal).toBe(2);
	} finally {
		socket.close();
	}
});

it('tears down the workspace around its services in order', () => {
	vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const subscribe = workspaceRouter.subscribeWorkspaceEvents;
	const unsubscribe = vi.fn<() => void>();
	vi.spyOn(workspaceRouter, 'subscribeWorkspaceEvents').mockImplementation((...args) =>
		unsubscribe.mockImplementation(subscribe(...args)),
	);
	const view = boot();
	const calls = {
		unsubscribe,
		TranscriptSearchStatusController: vi.spyOn(TranscriptSearchStatusController.prototype, 'destroy'),
		BrowserNotificationsRouter: vi.spyOn(BrowserNotificationsRouter.prototype, 'destroy'),
		BrowserNotificationCoordinator: vi.spyOn(BrowserNotificationCoordinator.prototype, 'destroy'),
		BrowserNotificationService: vi.spyOn(BrowserNotificationService.prototype, 'destroy'),
		SidebarSearchStore: vi.spyOn(SidebarSearchStore.prototype, 'destroy'),
		MinuteClockStore: vi.spyOn(MinuteClockStore.prototype, 'destroy'),
		WorkspaceLayoutPersistence: vi.spyOn(WorkspaceLayoutPersistence.prototype, 'destroy'),
		GhCapabilityStore: vi.spyOn(GhCapabilityStore.prototype, 'destroy'),
		ModelCatalogStore: vi.spyOn(ModelCatalogStore.prototype, 'dispose'),
		ReadReceiptOutboxStore: vi.spyOn(ReadReceiptOutboxStore.prototype, 'destroy'),
		ChatProcessingReconciler: vi.spyOn(ChatProcessingReconciler.prototype, 'destroy'),
		ConversationEvents: vi.spyOn(ConversationEvents.prototype, 'destroy'),
		WsConnection: vi.spyOn(WsConnection.prototype, 'disconnect'),
		ChatSessionsStore: vi.spyOn(ChatSessionsStore.prototype, 'setOwner'),
		SidebarProjectCollapseStore: vi.spyOn(SidebarProjectCollapseStore.prototype, 'destroy'),
		FileImageCache: vi.spyOn(FileImageCache.prototype, 'destroy'),
		TerminalClientIdentity: vi.spyOn(TerminalClientIdentity.prototype, 'destroy'),
	};
	view.unmount();
	const order = Object.entries(calls)
		.map(([name, spy]) => ({ name, at: spy.mock.invocationCallOrder[0] }))
		.filter(entry => entry.at !== undefined)
		.sort((a, b) => a.at - b.at)
		.map(entry => entry.name);
	expect(order).toEqual(Object.keys(calls));
	for (const [name, release] of Object.entries(calls)) {
		expect(release, name).toHaveBeenCalledTimes(name === 'BrowserNotificationCoordinator' ? 2 : 1);
	}
	expect(new Set(calls.BrowserNotificationCoordinator.mock.contexts).size).toBe(2);
	expect(calls.ChatSessionsStore).toHaveBeenCalledWith(null, { verifiedLogout: true });
});

it('gives the conversation and its callers one commands registry and clears it while the workspace is hidden', async () => {
	vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const attach = vi.spyOn(ConversationCommandsRegistry.prototype, 'attach');
	const view = boot();

	expect(attach).toHaveBeenCalledOnce();
	const registry = attach.mock.contexts[0];
	if (!(registry instanceof ConversationCommandsRegistry)) {
		throw new Error('Expected the conversation commands registry');
	}
	expect(registry.current?.panelActions).toBeTruthy();

	await view.rerender({ visible: false });

	expect(registry.current).toBeNull();

	await view.rerender({ visible: true });

	expect(attach).toHaveBeenCalledTimes(2);
	expect(attach.mock.contexts[1]).toBe(registry);
	expect(registry.current).not.toBeNull();
});

it('disconnects once and only the remounted workspace receives server events', () => {
	const socket = openPushFixture();
	const disconnected = vi.spyOn(WsConnection.prototype, 'disconnect');
	const invalidate = vi.spyOn(WorkflowWorkspace.prototype, 'invalidate');
	try {
		const first = boot();
		socket.open();
		socket.send({ type: 'workflows-invalidated', revision: 3 });
		expect(invalidate).toHaveBeenCalledOnce();
		first.unmount();
		socket.send({ type: 'workflows-invalidated', revision: 3 });
		expect(invalidate).toHaveBeenCalledOnce();
		boot();
		socket.open();
		socket.send({ type: 'workflows-invalidated', revision: 3 });
		expect(disconnected).toHaveBeenCalledOnce();
		expect(invalidate).toHaveBeenCalledTimes(2);
		expect(invalidate.mock.contexts[1]).not.toBe(invalidate.mock.contexts[0]);
	} finally {
		socket.close();
	}
});

it('initializes authenticated services once per sign-in and tracks server settings independently', async () => {
	const connect = vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const pause = vi.spyOn(WsConnection.prototype, 'pause');
	const recovery = vi.spyOn(FileSessionRegistry.prototype, 'initializeRecovery');
	const tabs = vi.spyOn(BrowserTabRegistry.prototype, 'initialize');
	const remote = vi.spyOn(RemoteSettingsStore.prototype, 'ensureLoadedInBackground');
	const searches = vi.spyOn(SidebarSearchStore.prototype, 'loadSavedSearches');
	const catalog = vi.spyOn(ModelCatalogStore.prototype, 'refreshIfStale');
	const executors = vi.spyOn(ExecutorsStore.prototype, 'refresh');
	const onboarding = vi.spyOn(AppShellStore.prototype, 'openOnboardingWizard');
	auth.availability = 'reauth-required';
	const view = boot();
	expect(pause).toHaveBeenCalledWith('missing-auth');
	const startup = [tabs, remote, searches, catalog, executors];
	for (const call of startup) expect(call).not.toHaveBeenCalled();
	auth.availability = 'active';
	flushSync();
	expect(connect).toHaveBeenCalledWith(auth.token, true);
	expect(recovery).toHaveBeenCalledWith('local');
	for (const call of startup) expect(call).toHaveBeenCalledOnce();
	expect(onboarding).toHaveBeenCalledOnce();
	const shell = onboarding.mock.contexts[0];
	const store = remote.mock.contexts[0];
	if (!(shell instanceof AppShellStore) || !(store instanceof RemoteSettingsStore)) {
		throw new Error('Expected workspace stores');
	}
	store.applySnapshot(makeRemoteSettingsSnapshot({ projectBasePath: '/changed' }));
	flushSync();
	expect(shell.projectBasePath).toBe('/changed');
	for (const call of startup) expect(call).toHaveBeenCalledOnce();
	await view.rerender({ visible: false });
	expect(pause).toHaveBeenCalledWith('workspace-inactive');
	auth.presentationOwner = { mode: 'authenticated', key: 'user-a' };
	auth.availability = 'reauth-required';
	flushSync();
	expect(shell.projectBasePath).toBe('/changed');
	auth.presentationOwner = null;
	flushSync();
	expect(shell.projectBasePath).toBe('/');
	auth.availability = 'active';
	flushSync();
	for (const call of startup) expect(call).toHaveBeenCalledTimes(2);
	expect(connect).toHaveBeenCalledOnce();
	await view.rerender({ visible: true });
	expect(connect).toHaveBeenCalledTimes(2);
	expect(onboarding).toHaveBeenCalledOnce();
	expect(recovery).toHaveBeenCalledOnce();
});

it('starts terminals once when their identity arrives while signed out', async () => {
	vi.useFakeTimers();
	try {
		vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
		const initialize = vi.spyOn(TerminalRegistry.prototype, 'initialize').mockResolvedValue();
		boot();
		auth.availability = 'reauth-required';
		flushSync();
		await vi.advanceTimersByTimeAsync(1_000);
		expect(initialize).not.toHaveBeenCalled();
		auth.availability = 'active';
		flushSync();
		await vi.advanceTimersByTimeAsync(0);
		expect(initialize).toHaveBeenCalledOnce();
	} finally {
		vi.useRealTimers();
	}
});

it.each(['answers', 'fails'] as const)('keeps newer rows when the history request of a replaced workspace %s late', async (outcome) => {
	vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const connected = vi.spyOn(ChatSessionsStore.prototype, 'setConnected');
	const reads: PromiseWithResolvers<Response>[] = [];
	vi.stubGlobal('fetch', vi.fn((input: RequestInfo | URL) => {
		const response = Promise.withResolvers<Response>();
		if (/\/chats\/(?:combined-)?messages/.test(String(input))) reads.push(response);
		return response.promise;
	}));
	const chatId = '1788698026082000';
	const history = (last: number, content: string) => Response.json({
		chatId, limit: 50, historyState: { kind: 'complete' }, transcriptViewId: 'view', resendCandidates: [],
		messages: Array.from({ length: last }, (_, index) => ({ ordinal: index + 1, message: {
			type: 'assistant-message', timestamp: '2026-01-01T00:00:00.000Z', content,
		} })),
		lastOrdinal: last, pageOldestOrdinal: 1, pageNewestOrdinal: last, nextBeforeOrdinal: null, hasMore: false,
	});
	settings.set('combineToolUseMessages', false);
	const open = () => {
		const view = mountDirectly();
		const sessions = connected.mock.contexts.at(-1);
		if (!(sessions instanceof ChatSessionsStore)) throw new Error('Expected the chat sessions');
		sessions.upsertServerChat(chatEntry(chatId));
		sessions.setSelectedChatId(chatId);
		flushSync();
		return view;
	};
	const stored = () => new ChatTranscriptCache({ limit: 10 }).hydrate(chatId)?.messages.map(({ ordinal }) => ordinal);
	vi.useFakeTimers();
	let second: ReturnType<typeof open> | undefined;
	try {
		expect(stored()).toBeUndefined();
		const first = open();
		await vi.advanceTimersByTimeAsync(100);
		expect(reads).toHaveLength(1);
		void unmount(first);
		second = open();
		await vi.advanceTimersByTimeAsync(100);
		expect(reads).toHaveLength(2);
		reads[1]!.resolve(history(3, 'new'));
		await vi.advanceTimersByTimeAsync(1_500);
		expect(stored()).toEqual([1, 2, 3]);
		if (outcome === 'answers') reads[0]!.resolve(history(1, 'old'));
		else reads[0]!.reject(new TypeError('connection closed'));
		await vi.advanceTimersByTimeAsync(1_500);
		expect(stored()).toEqual([1, 2, 3]);
	} finally {
		if (second) void unmount(second);
		new ChatTranscriptCache({ limit: 10 }).remove(chatId);
		vi.useRealTimers();
	}
});

it('updates the image budget and both editor themes and terminal colors', async () => {
	vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const budget = vi.spyOn(FileImageCache.prototype, 'setIdleBudget');
	const files = vi.spyOn(FileSessionRegistry.prototype, 'setThemePresentation');
	const workflows = vi.spyOn(WorkflowWorkspace.prototype, 'setThemePresentation');
	const terminals = vi.spyOn(TerminalRegistry.prototype, 'setThemePresentation');
	const view = boot();
	const editorPresentation = { colorScheme: 'dark', rendererPalette: 'owl' } as const;
	const terminalPresentation = {
		...editorPresentation, background: 'black', foreground: 'white', cursor: 'white',
		selectionBackground: 'blue', selectionForeground: 'white',
	};
	settings.set('imageCacheSizeMiB', 32);
	await view.rerender({ editorPresentation, terminalPresentation });
	expect(budget).toHaveBeenLastCalledWith(32 * 1024 * 1024);
	expect(files).toHaveBeenCalledWith(editorPresentation);
	expect(workflows).toHaveBeenCalledWith(editorPresentation);
	expect(terminals).toHaveBeenCalledWith(terminalPresentation);
});

it('suspends on page hide, resumes persisted pages and stops listening after teardown', async () => {
	vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
	const persist = vi.spyOn(WorkflowWorkspace.prototype, 'persistAll');
	const suspend = vi.spyOn(WorkflowWorkspace.prototype, 'suspendRequests');
	const resume = vi.spyOn(WorkflowWorkspace.prototype, 'resumeRequests');
	const invalidate = vi.spyOn(WorkflowWorkspace.prototype, 'invalidateDefinitionCatalog');
	const refresh = vi.spyOn(ChatSessionsStore.prototype, 'quietRefreshChats');
	const identity = vi.spyOn(TerminalClientIdentity.prototype, 'destroy');
	const terminalAuth = vi.spyOn(TerminalRegistry.prototype, 'authChanged');
	vi.spyOn(ExecutorsStore.prototype, 'refresh').mockResolvedValue();
	vi.spyOn(ModelCatalogStore.prototype, 'recoverActive').mockResolvedValue();
	const transcriptRecovery = vi.spyOn(ChatReconnectCoordinator.prototype, 'recoverVisibleErroredPanels')
		.mockResolvedValue();
	const view = boot();
	terminalAuth.mockClear();
	const show = () => window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true }));
	window.dispatchEvent(Object.assign(new Event('pagehide'), { persisted: true }));
	expect(terminalAuth).toHaveBeenCalledExactlyOnceWith(false);
	expect(persist).toHaveBeenCalledBefore(suspend);
	expect(identity).toHaveBeenCalledOnce();
	window.dispatchEvent(new Event('pageshow'));
	expect(resume).not.toHaveBeenCalled();
	show();
	expect(resume).toHaveBeenCalledOnce();
	expect(refresh).toHaveBeenCalledOnce();
	await vi.waitFor(() => expect(transcriptRecovery).toHaveBeenCalledOnce());
	document.dispatchEvent(new Event('visibilitychange'));
	await vi.waitFor(() => expect(transcriptRecovery).toHaveBeenCalledTimes(2));
	expect(refresh).toHaveBeenCalledTimes(2);
	await view.rerender({ visible: false });
	document.dispatchEvent(new Event('visibilitychange'));
	expect(invalidate).toHaveBeenCalled();
	expect(refresh).toHaveBeenCalledTimes(2);
	expect(transcriptRecovery).toHaveBeenCalledTimes(2);
	view.unmount();
	expect(identity).toHaveBeenCalledTimes(2);
	expect(identity.mock.contexts[1]).not.toBe(identity.mock.contexts[0]);
	vi.clearAllMocks();
	show();
	window.dispatchEvent(new Event('pagehide'));
	document.dispatchEvent(new Event('visibilitychange'));
	auth.availability = 'reauth-required';
	flushSync();
	for (const call of [persist, suspend, resume, invalidate, refresh, identity, transcriptRecovery]) expect(call).not.toHaveBeenCalled();
});

it('joins initial boot recovery and reconciles executor snapshots on a subsequent reconnect', async () => {
	const socket = openPushFixture();
	const permissions = vi.spyOn(BrowserNotificationsRouter.prototype, 'releasePermissions');
	const providers = vi.spyOn(ApiProvidersStore.prototype, 'reconcileOnReconnect');
	const stale = vi.spyOn(ModelCatalogStore.prototype, 'markAllReconnectStale');
	const remote = vi.spyOn(RemoteSettingsStore.prototype, 'refreshLatest');
	const reconcile = vi.spyOn(ModelCatalogStore.prototype, 'reconcileExecutors');
	const refresh = vi.spyOn(ChatSessionsStore.prototype, 'quietRefreshChats');
	const clock = vi.spyOn(Date, 'now').mockReturnValue(1_000);
	try {
		const view = boot();
		expect(providers).not.toHaveBeenCalled();
		socket.open();
		flushSync();
		expect(providers).not.toHaveBeenCalled();
		expect(stale).not.toHaveBeenCalled();
		expect(remote).toHaveBeenCalledOnce();
		clock.mockReturnValue(2_000);
		socket.open();
		flushSync();
		expect(providers).toHaveBeenCalledOnce();
		expect(stale).toHaveBeenCalledOnce();
		const local = new ExecutorsStore().executors;
		const send = (executors: typeof local) => {
			socket.send({ type: 'executors-changed', executors });
			flushSync();
		};
		send(local);
		expect(reconcile).toHaveBeenCalledWith(local);
		send(local);
		expect(refresh).not.toHaveBeenCalled();
		send([]);
		expect(refresh).toHaveBeenCalledOnce();
		expect(permissions).not.toHaveBeenCalled();
		await view.rerender({ visible: false });
		expect(permissions).toHaveBeenCalledOnce();
	} finally {
		socket.close();
	}
});

it('initializes terminals after identity establishment and reuses them across authentication changes', async () => {
	vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const initialize = vi.spyOn(TerminalRegistry.prototype, 'initialize').mockResolvedValue();
	const changed = vi.spyOn(TerminalRegistry.prototype, 'authChanged');
	const view = boot();
	await vi.waitFor(() => expect(initialize).toHaveBeenCalledOnce());
	changed.mockClear();
	auth.availability = 'reauth-required';
	flushSync();
	await Promise.resolve();
	expect(changed).toHaveBeenLastCalledWith(false);
	auth.availability = 'active';
	flushSync();
	await Promise.resolve();
	expect(changed).toHaveBeenLastCalledWith(true);
	expect(initialize).toHaveBeenCalledOnce();
	view.unmount();
	changed.mockClear();
	auth.availability = 'reauth-required';
	flushSync();
	await Promise.resolve();
	expect(changed).not.toHaveBeenCalled();
});

it('flushes the layout and releases the socket and identity despite a terminal teardown error', async () => {
	vi.spyOn(WsConnection.prototype, 'connect').mockImplementation(() => {});
	const view = mountDirectly();
	vi.spyOn(TerminalRegistry.prototype, 'destroy').mockImplementationOnce(() => {
		throw new Error('terminal disposal failed');
	});
	const releases = [
		vi.spyOn(WorkspaceLayoutPersistence.prototype, 'destroy'),
		vi.spyOn(WsConnection.prototype, 'disconnect'),
		vi.spyOn(TerminalClientIdentity.prototype, 'destroy'),
	];
	await expect(unmount(view)).rejects.toThrow('terminal disposal failed');
	for (const release of releases) expect(release).toHaveBeenCalledOnce();
});
