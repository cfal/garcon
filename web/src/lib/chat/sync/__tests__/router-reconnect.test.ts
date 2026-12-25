import { afterEach, describe, expect, it, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import RouterIntegrationHost from './RouterIntegrationHost.svelte';
import { createStores } from './router-stores';
import { WsConnection } from '$lib/ws/connection.svelte';
import { ConversationEvents } from '../conversation-events.js';
import ReconnectCoordinatorTestHost from '$lib/chat/sync/__tests__/ReconnectCoordinatorTestHost.svelte';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import { ConversationPanelRegistry } from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import { reloadChatFromNative } from '$lib/chat/conversation/reload-chat.js';
import { AssistantMessage, BashToolUseMessage, PermissionRequestMessage } from '$shared/chat-types';
import type { CompleteChatHistoryResponse } from '$shared/chat-view';
import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import { getChatSnapshot } from '$lib/api/chats.js';
import * as chatsApi from '$lib/api/chats.js';
import type { ChatSnapshotResponse } from '$shared/chat-snapshot';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import { ApiError } from '$lib/api/client.js';
import { TS, RouterTestSocket, confirmHeartbeat, executionControl, transientFeed, chatSnapshot } from './router-fixtures';

vi.mock('$lib/api/chats.js', async (importOriginal) => ({
	...(await importOriginal<typeof import('$lib/api/chats.js')>()),
	getChatSnapshot: vi.fn(),
}));

describe('event router integration', () => {
	afterEach(() => {
		vi.mocked(getChatSnapshot).mockReset();
	});

	it.each(['control', 'transient'] as const)('fences a delayed unseen-process %s broadcast before routing or steer recovery', async kind => {
		const clock = vi.spyOn(performance, 'now').mockReturnValue(10);
		const socket = new RouterTestSocket();
		vi.stubGlobal('WebSocket', class extends RouterTestSocket { constructor() { super(); return socket; } });
		const cache = new ChatTranscriptCache({ limit: 10 });
		cache.replaceFromPage('chat-a', { transcriptViewId: 'view', lastOrdinal: 1,
			pageOldestOrdinal: 1, pageNewestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
			messages: [{ ordinal: 1, message: new AssistantMessage(TS, 'Synthetic response') }] });
		const overlays = new ConversationTranscriptOverlayStore();
		const lifecycle = new ConversationLifecycleState();
		const panels = new ConversationPanelRegistry({ cache, overlays,
			lifecycle: { forChat: () => lifecycle, remove() {} },
			getComposerAnchorSurfaceId: () => null, getSelectedChatId: () => 'chat-a' });
		const refreshTranscript = vi.spyOn(panels, 'loadChatSnapshot');
		const controlChanged = vi.fn((chatId: string, control: Parameters<ConversationPanelRegistry['reconcileQueuedSteers']>[1]) =>
			panels.reconcileQueuedSteers(chatId, control));
		const ui = new ConversationUiState(controlChanged);
		ui.confirmExecutionControlSocketInstance('first', 10);
		ui.setExecutionControlFromRefresh('chat-a', executionControl('first', 1, 'old'));
		const connection = new WsConnection();
		const events = new ConversationEvents(connection);
		const queued = executionControl('successor', 1, 'Synthetic guidance');
		vi.mocked(getChatSnapshot).mockResolvedValue(chatSnapshot('view'));
		const refresh = vi.fn(async () => ({ control: queued }));
		const coordinator = render(ReconnectCoordinatorTestHost, { options: {
			ws: connection, panels, conversationUi: ui,
			sessions: {
				selectedChatId: 'chat-a',
				refreshAfterReconnect: vi.fn(async () => undefined),
				confirmController: vi.fn(),
			},
			getExecutionControl: refresh, getBackgroundCursors: () => [], markBackgroundStale() {},
		} });
		const router = render(RouterIntegrationHost, { stream: events, stores: createStores({ conversationUi: ui }) });
		try {
			clock.mockReturnValue(15);
			connection.connect('token');
			socket.open();
			flushSync();
			expect(socket.send).toHaveBeenCalledOnce();
			const query = JSON.parse(socket.send.mock.calls[0]![0]) as { clientRequestId: string };
			const response = ui.captureExecutionResponse();
			clock.mockReturnValue(20);
			response.setExecutionControlFromRefresh('chat-a', queued);
			ui.setTransientFeedFromSnapshot({ ...transientFeed('view'), serverInstanceId: 'successor' });
			panels.upsertOptimisticInput('chat-a', { chatId: 'chat-a', clientMessageId: 'input', content: 'Synthetic guidance',
				createdAt: TS, delivery: 'pending', placement: 'live-tail' });
			panels.reconcileQueuedSteers('chat-a', ui.getExecutionControl('chat-a'), {
				clientMessageId: 'input', entryId: 'entry-successor', serverInstanceId: 'successor',
			});
			socket.message({ type: 'reconnect-state', clientRequestId: query.clientRequestId, serverInstanceId: 'unseen',
				processing: { outcome: 'snapshot', chats: [] }, controlResults: [] });
			await vi.waitFor(() => expect(refresh).toHaveBeenCalledOnce());
			controlChanged.mockClear();
			refreshTranscript.mockClear();
			clock.mockReturnValue(25);
			const frame = (serverInstanceId: string) => kind === 'control'
				? { type: 'chat-execution-control-updated', chatId: 'chat-a', control: executionControl(serverInstanceId, 2, 'Edited guidance') }
				: { type: 'chat-transient-feed-mutation', ...transientFeed('view', 1), serverInstanceId,
					mutation: { kind: 'clear-run', runId: 'run' } };
			const delivered = vi.fn();
			connection.onMessageType('chat-execution-control-updated', delivered);
			connection.onMessageType('chat-transient-feed-mutation', delivered);
			socket.message(frame('unseen'));
			flushSync();
			await Promise.resolve();
			expect(delivered).not.toHaveBeenCalled();
			expect(ui.getExecutionControl('chat-a')).toEqual(queued);
			expect(controlChanged).not.toHaveBeenCalled();
			expect(refreshTranscript).not.toHaveBeenCalled();
			expect(overlays.forChat('chat-a').optimisticInputs.map(input => input.clientMessageId)).toEqual(['input']);

			socket.message(frame('successor'));
			flushSync();
			expect(delivered).toHaveBeenCalledOnce();
			if (kind === 'control') expect(ui.getExecutionControl('chat-a')?.version).toBe(2);
			else expect(ui.getTransientFeed('chat-a')?.transientRevision).toBe(1);
			expect(overlays.forChat('chat-a').optimisticInputs).toHaveLength(1);
		} finally {
			router.unmount();
			coordinator.unmount();
			events.destroy();
			connection.disconnect();
			panels.destroy();
			cache.remove('chat-a');
			cache.flush();
			clock.mockRestore();
			vi.unstubAllGlobals();
		}
	});

	it.each((['control', 'transient'] as const).flatMap(kind =>
		['success', 'retry', 'newer-live-update', 'view-change', 'disconnect', 'unmount', 'deletion', 'not-found'].map(completion => ({ kind, completion })),
	))('catches up a suppressed successor $kind update ($completion)', async ({ kind, completion }) => {
		const clock = vi.spyOn(performance, 'now').mockReturnValue(10);
		const socket = new RouterTestSocket();
		vi.stubGlobal('WebSocket', class extends RouterTestSocket { constructor() { super(); return socket; } });
		const cache = new ChatTranscriptCache({ limit: 10 });
		const panels = new ConversationPanelRegistry({ cache, overlays: new ConversationTranscriptOverlayStore(),
			lifecycle: { forChat: () => new ConversationLifecycleState(), remove() {} },
			getComposerAnchorSurfaceId: () => null, getSelectedChatId: () => 'chat-a' });
		const ui = new ConversationUiState();
		const connection = new WsConnection();
		const events = new ConversationEvents(connection);
		const fallback = Promise.withResolvers<{ control: ReturnType<typeof executionControl> }>();
		const refresh = vi.fn(() => fallback.promise);
		const empty = executionControl('successor', 0, '');
		empty.queue.entries = [];
		const latest = executionControl('successor', 2, 'Guidance queued by CLI');
		latest.queue.pause = { id: 'pause', kind: 'manual', pausedAt: TS };
		const latestTransient = { ...transientFeed('view', 2), serverInstanceId: 'successor' };
		const snapshot = { ...chatSnapshot('view'), control: latest, transientFeed: latestTransient };
		const catchup = Promise.withResolvers<ChatSnapshotResponse>();
		vi.mocked(getChatSnapshot).mockReturnValueOnce(catchup.promise).mockResolvedValue(snapshot);
		const coordinator = render(ReconnectCoordinatorTestHost, { options: {
			ws: connection, panels, conversationUi: ui,
			sessions: {
				selectedChatId: 'chat-a',
				refreshAfterReconnect: vi.fn(async () => undefined),
				confirmController: vi.fn(),
			},
			getExecutionControl: refresh, getBackgroundCursors: () => [], markBackgroundStale() {},
		} });
		const router = render(RouterIntegrationHost, { stream: events, stores: createStores({ conversationUi: ui }) });
		try {
			connection.connect('token');
			socket.open();
			flushSync();
			const query = JSON.parse(socket.send.mock.calls[0]![0]) as { clientRequestId: string };
			clock.mockReturnValue(20);
			ui.captureExecutionResponse().setExecutionControlFromRefresh('chat-a', executionControl('retired', 1, 'Old guidance'));
			socket.message({ type: 'reconnect-state', clientRequestId: query.clientRequestId, serverInstanceId: 'successor',
				processing: { outcome: 'snapshot', chats: [] }, controlResults: [] });
			await vi.waitFor(() => expect(refresh).toHaveBeenCalledOnce());
			const delivered = vi.fn();
			connection.onMessageType('chat-execution-control-updated', delivered);
			connection.onMessageType('chat-transient-feed-mutation', delivered);
			socket.message(kind === 'control'
				? { type: 'chat-execution-control-updated', chatId: 'chat-a', control: latest }
				: { type: 'chat-transient-feed-mutation', ...latestTransient, mutation: { kind: 'clear-run', runId: 'run' } });
			flushSync();
			expect(delivered).not.toHaveBeenCalled();
			fallback.resolve({ control: empty });
			await vi.waitFor(() => expect(ui.getExecutionControl('chat-a')).toEqual(empty));
			clock.mockReturnValue(30);
			await confirmHeartbeat(connection, socket, 'successor');
			await confirmHeartbeat(connection, socket, 'successor');
			expect(getChatSnapshot).toHaveBeenCalledOnce();
			if (completion === 'disconnect') {
				connection.disconnect();
				flushSync();
			} else if (completion === 'unmount') coordinator.unmount();
			else if (completion === 'deletion') {
				socket.message({ type: 'chat-session-deleted', chatId: 'chat-a' });
				flushSync();
			} else if (completion === 'view-change') {
				ui.setTransientFeedFromSnapshot({ ...latestTransient, transcriptViewId: 'replacement' });
			} else if (completion === 'newer-live-update') {
				socket.message({ type: 'chat-execution-control-updated', chatId: 'chat-a', control: { ...latest, version: 3 } });
				flushSync();
			}
			if (completion === 'retry') catchup.reject(new Error('Temporarily unavailable'));
			else if (completion === 'not-found') catchup.reject(new ApiError(404, 'Chat deleted'));
			else catchup.resolve(snapshot);
			await catchup.promise.catch(() => undefined);
			await new Promise<void>(resolve => setTimeout(resolve, 0));
			if (['disconnect', 'unmount', 'deletion', 'not-found'].includes(completion)) {
				expect(ui.getExecutionControl('chat-a')?.version).not.toBe(2);
				expect(ui.getTransientFeed('chat-a')).toBeNull();
			} else if (completion === 'view-change') {
				expect(ui.getTransientFeed('chat-a')?.transcriptViewId).toBe('replacement');
			} else {
				if (completion === 'retry') {
					expect(ui.getExecutionControl('chat-a')).toEqual(empty);
					await confirmHeartbeat(connection, socket, 'successor');
				}
				await vi.waitFor(() => expect(ui.getExecutionControl('chat-a')).toEqual({ ...latest,
					version: completion === 'newer-live-update' ? 3 : latest.version }));
				expect(ui.getTransientFeed('chat-a')).toEqual(latestTransient);
			}
			if (!['disconnect', 'unmount', 'view-change'].includes(completion)) {
				await confirmHeartbeat(connection, socket, 'successor');
				expect(getChatSnapshot).toHaveBeenCalledTimes(completion === 'retry' ? 2 : 1);
			}
		} finally {
			router.unmount();
			coordinator.unmount();
			events.destroy();
			connection.disconnect();
			panels.destroy();
			cache.flush();
			clock.mockRestore();
			vi.unstubAllGlobals();
		}
	});

	it('keeps catch-up permissions when an older same-instance router snapshot returns', async () => {
		const clock = vi.spyOn(performance, 'now').mockReturnValue(10);
		const socket = new RouterTestSocket();
		vi.stubGlobal('WebSocket', class extends RouterTestSocket { constructor() { super(); return socket; } });
		const cache = new ChatTranscriptCache({ limit: 10 });
		const panels = new ConversationPanelRegistry({ cache, overlays: new ConversationTranscriptOverlayStore(),
			lifecycle: { forChat: () => new ConversationLifecycleState(), remove() {} },
			getComposerAnchorSurfaceId: () => null, getSelectedChatId: () => 'chat-a' });
		const ui = new ConversationUiState();
		ui.activateTransientFeed('chat-a');
		const connection = new WsConnection();
		const events = new ConversationEvents(connection);
		const control = executionControl('successor', 1, 'Queued guidance');
		const fallback = Promise.withResolvers<{ control: ChatExecutionControlState }>();
		const refresh = vi.fn(() => fallback.promise);
		const snapshot = (view: string, permission: string, revision = 1): ChatSnapshotResponse => ({
			...chatSnapshot(view), control, transientFeed: {
				...transientFeed(view, revision), serverInstanceId: 'successor', rows: [{
					permissionOccurrenceId: permission, runId: 'run', displayOrder: 1,
					transcript: { transcriptViewId: view, afterOrdinal: 1 },
					message: new PermissionRequestMessage(TS, permission, new BashToolUseMessage(TS, 'tool', 'pwd')),
				}],
			},
		});
		const old = snapshot('view-old', 'permission-old', 2);
		const current = snapshot('view-current', 'permission-current');
		const held = Promise.withResolvers<ChatSnapshotResponse>();
		vi.mocked(getChatSnapshot).mockReturnValueOnce(held.promise).mockResolvedValue(current);
		const coordinator = render(ReconnectCoordinatorTestHost, { options: {
			ws: connection, panels, conversationUi: ui,
			sessions: {
				selectedChatId: 'chat-a',
				refreshAfterReconnect: vi.fn(async () => undefined),
				confirmController: vi.fn(),
			},
			getExecutionControl: refresh, getBackgroundCursors: () => [], markBackgroundStale() {},
		} });
		const router = render(RouterIntegrationHost, { stream: events, stores: createStores({ conversationUi: ui }) });
		try {
			connection.connect('token');
			socket.open();
			flushSync();
			const query = JSON.parse(socket.send.mock.calls[0]![0]) as { clientRequestId: string };
			clock.mockReturnValue(20);
			ui.setExecutionControlFromRefresh('chat-a', executionControl('retired', 1, 'Old guidance'));
			socket.message({ type: 'chat-execution-control-updated', chatId: 'chat-a', control });
			socket.message({ type: 'reconnect-state', clientRequestId: query.clientRequestId, serverInstanceId: 'successor',
				processing: { outcome: 'snapshot', chats: [] }, controlResults: [] });
			await vi.waitFor(() => expect(refresh).toHaveBeenCalledOnce());
			fallback.resolve({ control });
			await vi.waitFor(() => expect(ui.getExecutionControl('chat-a')).toEqual(control));
			ui.setTransientFeedFromSnapshot({ ...old.transientFeed, transientRevision: 0 });
			socket.message({ type: 'chat-transient-feed-mutation', ...old.transientFeed,
				mutation: { kind: 'clear-run', runId: 'run' } });
			flushSync();
			expect(getChatSnapshot).toHaveBeenCalledOnce();
			clock.mockReturnValue(30);
			await confirmHeartbeat(connection, socket, 'successor');
			await vi.waitFor(() => expect(ui.getTransientFeed('chat-a')).toEqual(current.transientFeed));
			held.resolve(old);
			await held.promise;
			await Promise.resolve();
			expect(ui.getTransientFeed('chat-a')).toEqual(current.transientFeed);
			expect(ui.pendingPermissionRequests.map(request => request.permissionOccurrenceId)).toEqual(['permission-current']);
			await confirmHeartbeat(connection, socket, 'successor');
			expect(getChatSnapshot).toHaveBeenCalledTimes(2);
			const latest = snapshot('view-current', 'permission-current', 3);
			vi.mocked(getChatSnapshot).mockResolvedValue(latest);
			socket.message({ type: 'chat-transient-feed-mutation', ...latest.transientFeed,
				mutation: { kind: 'clear-run', runId: 'run' } });
			flushSync();
			await vi.waitFor(() => expect(ui.getTransientFeed('chat-a')).toEqual(latest.transientFeed));
			expect(getChatSnapshot).toHaveBeenCalledTimes(3);
		} finally {
			held.resolve(old);
			fallback.resolve({ control });
			router.unmount();
			coordinator.unmount();
			events.destroy();
			connection.disconnect();
			panels.destroy();
			cache.flush();
			clock.mockRestore();
			vi.unstubAllGlobals();
		}
	});

	it.each(['broadcast', 'native-reload'] as const)('fences held permission catch-up after %s replacement', async replacement => {
		const clock = vi.spyOn(performance, 'now').mockReturnValue(10);
		const socket = new RouterTestSocket();
		vi.stubGlobal('WebSocket', class extends RouterTestSocket { constructor() { super(); return socket; } });
		const cache = new ChatTranscriptCache({ limit: 10 });
		const page: CompleteChatHistoryResponse = { chatId: 'chat-a', transcriptViewId: 'view', lastOrdinal: 1,
			pageOldestOrdinal: 1, pageNewestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false,
			messages: [{ ordinal: 1, message: new AssistantMessage(TS, 'Synthetic response') }],
			historyState: { kind: 'complete' }, limit: 50, resendCandidates: [] };
		cache.replaceFromPage('chat-a', page);
		const history = Promise.withResolvers<CompleteChatHistoryResponse>();
		const read = vi.spyOn(chatsApi, 'getChatMessages').mockResolvedValue(page);
		const panels = new ConversationPanelRegistry({ cache, overlays: new ConversationTranscriptOverlayStore(),
			lifecycle: { forChat: () => new ConversationLifecycleState(), remove() {} },
			getComposerAnchorSurfaceId: () => null, getSelectedChatId: () => 'chat-a' });
		const ui = new ConversationUiState();
		ui.activateTransientFeed('chat-a');
		const connection = new WsConnection();
		const events = new ConversationEvents(connection);
		const catchup = Promise.withResolvers<ChatSnapshotResponse>();
		const control = executionControl('successor', 1, 'Queued guidance');
		const snapshot: ChatSnapshotResponse = { ...chatSnapshot('view'), control,
			transcript: { availability: 'available', ...page },
			transientFeed: { ...transientFeed('view', 1), serverInstanceId: 'successor', rows: [{
				permissionOccurrenceId: 'obsolete-permission', runId: 'run', displayOrder: 1,
				transcript: { transcriptViewId: 'view', afterOrdinal: 1 },
				message: new PermissionRequestMessage(TS, 'obsolete-permission', new BashToolUseMessage(TS, 'tool', 'pwd')) }] } };
		const replacementFeed = { ...transientFeed('replacement'), serverInstanceId: 'successor' };
		vi.mocked(getChatSnapshot).mockReturnValueOnce(catchup.promise).mockResolvedValue({ ...snapshot, transientFeed: replacementFeed,
			transcript: { availability: 'available', ...page, transcriptViewId: 'replacement' } });
		const refresh = vi.fn(async () => ({ control }));
		const coordinator = render(ReconnectCoordinatorTestHost, { options: {
			ws: connection, panels, conversationUi: ui,
			sessions: {
				selectedChatId: 'chat-a',
				refreshAfterReconnect: vi.fn(async () => undefined),
				confirmController: vi.fn(),
			},
			getExecutionControl: refresh, getBackgroundCursors: () => [], markBackgroundStale() {},
		} });
		const defaults = createStores({ conversationUi: ui });
		const router = render(RouterIntegrationHost, { stream: events, stores: {
			...defaults, panels,
		} });
		try {
			panels.reconcile([{ chatId: 'chat-a', surfaceId: 'chat-view:window-one', windowId: 'window-one',
				presentation: 'window-one', snapshotAdmission: 'admitted' }]);
			await panels.loadChatSnapshot('chat-a');
			read.mockReturnValue(history.promise);
			connection.connect('token');
			socket.open();
			flushSync();
			const query = JSON.parse(socket.send.mock.calls[0]![0]) as { clientRequestId: string };
			clock.mockReturnValue(20);
			ui.setExecutionControlFromRefresh('chat-a', executionControl('retired', 1, 'Old guidance'));
			socket.message({ type: 'chat-execution-control-updated', chatId: 'chat-a', control });
			socket.message({ type: 'reconnect-state', clientRequestId: query.clientRequestId, serverInstanceId: 'successor',
				processing: { outcome: 'snapshot', chats: [] }, controlResults: [] });
			await vi.waitFor(() => expect(ui.getExecutionControl('chat-a')).toEqual(control));
			clock.mockReturnValue(30);
			await confirmHeartbeat(connection, socket, 'successor');
			expect(getChatSnapshot).toHaveBeenCalledOnce();
			if (replacement === 'broadcast') {
				socket.message({ type: 'chat-transcript-replaced', chatId: 'chat-a', previousTranscriptViewId: 'view',
					transcriptViewId: 'replacement', lastOrdinal: 1 });
				flushSync();
				expect(cache.readAppliedCursor('chat-a')).toMatchObject({ transcriptViewId: 'view', stale: true });
			} else {
				const reloading = reloadChatFromNative(connection, panels, 'chat-a', {
					signal: new AbortController().signal, onProgress() {},
				});
				const request = JSON.parse(socket.send.mock.calls.at(-1)![0]) as { clientRequestId: string; type: string };
				expect(request.type).toBe('chat-reload');
				socket.message({ ...page, type: 'chat-reloaded', clientRequestId: request.clientRequestId,
					transcriptViewId: 'replacement' });
				await expect(reloading).resolves.toBe('reloaded');
				expect(cache.readAppliedCursor('chat-a')).toMatchObject({ transcriptViewId: 'replacement', stale: false });
				panels.upsertOptimisticInput('chat-a', { chatId: 'chat-a', clientMessageId: 'new-input', content: 'New guidance',
					createdAt: TS, delivery: 'pending', placement: 'live-tail' });
			}
			expect(ui.getTransientFeed('chat-a')).toBeNull();
			catchup.resolve(snapshot);
			await catchup.promise;
			await new Promise<void>(resolve => setTimeout(resolve, 0));
			expect(ui.pendingPermissionRequests).toEqual([]);
			if (replacement === 'broadcast') history.resolve({ ...page, transcriptViewId: 'replacement' });
			await vi.waitFor(() => expect(panels.panel('chat-view:window-one')?.transcript.transcriptViewId).toBe('replacement'));
			await confirmHeartbeat(connection, socket, 'successor');
			await vi.waitFor(() => expect(ui.getTransientFeed('chat-a')).toEqual(replacementFeed));
			expect(getChatSnapshot).toHaveBeenCalledTimes(2);
			expect(ui.pendingPermissionRequests).toEqual([]);
			expect(read).toHaveBeenCalledTimes(replacement === 'broadcast' ? 2 : 1);
			expect(panels.overlayFor('chat-a')?.optimisticInputs.map(input => input.clientMessageId))
				.toEqual(replacement === 'native-reload' ? ['new-input'] : []);
		} finally {
			history.resolve({ ...page, transcriptViewId: 'replacement' });
			router.unmount();
			coordinator.unmount();
			events.destroy();
			connection.disconnect();
			panels.destroy();
			cache.remove('chat-a');
			cache.flush();
			read.mockRestore();
			clock.mockRestore();
			vi.unstubAllGlobals();
		}
	});
});
