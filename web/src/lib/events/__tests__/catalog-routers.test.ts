import { describe, expect, it, vi } from 'vitest';
import { ChatSessionsStore } from '$lib/chat/sessions/chat-sessions.svelte.js';
import { chatListResponse } from '$lib/chat/sessions/__tests__/chat-list-fixtures.js';
import { workflowSidebarRun } from '$lib/workflows/__tests__/workflow-fixtures.js';
import type { ChatListResponse } from '$shared/chat-list';
import * as events from '$shared/ws-events';
import type { RemoteSettingsSnapshot } from '$shared/settings';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture';
import { createDrainCursor } from '$lib/ws/drain';
import { WsConnection } from '$lib/ws/connection.svelte.js';
import { localExecutor, remoteExecutor } from '$lib/executors/__tests__/fixtures';
import { ExecutorsStore } from '$lib/executors/executors-store.svelte.js';
import { TicketsInvalidationHub } from '$lib/tickets/catalog/tickets-invalidation-hub';
import { subscribeWorkspaceEvents } from '../workspace-router';
import { TranscriptSearchStatusController } from '../transcript-search-status-controller';

function makeSnapshot(overrides: Partial<RemoteSettingsSnapshot> = {}): RemoteSettingsSnapshot {
	return {
		version: 1,
		features: {
			transcriptSearch: { enabled: false },
		},
		ui: {},
		uiEffective: {},
		paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
		pinnedChatIds: [],
		recentAgentSettings: [
			{
				agentId: 'claude',
				model: 'opus',
				apiProviderId: null,
				modelEndpointId: null,
				modelProtocol: null,
			},
		],
		executionDefaults: {
			global: {
				permissionMode: 'default',
				thinkingMode: 'none',
				agentSettingsById: {},
			},
			byAgent: {},
		},
		projectBasePath: '/workspace',
		telegram: {
			botTokenAvailable: false,
			botUsername: null,
			botFirstName: null,
			recipientUsername: null,
			recipientDisplayName: null,
			recipientLinked: false,
			pendingLink: false,
			linkUrl: null,
		},
		...overrides,
	};
}

describe('workspace event routing over the socket', () => {
	it('coalesces workflow invalidations into the initial shared chat-list lifecycle', async () => {
		const fixture = openPushFixture();
		const requests: PromiseWithResolvers<ChatListResponse>[] = [];
		const listChats = vi.fn(() => {
			const request = Promise.withResolvers<ChatListResponse>();
			requests.push(request);
			return request.promise;
		});
		const chatSessions = new ChatSessionsStore({ listChats });
		const invalidate = vi.fn();
		const unsubscribe = subscribeWorkspaceEvents(fixture.ws, {
			apiProviders: { invalidate: vi.fn() },
			chatBoardInvalidations: { publish: vi.fn() },
			executors: new ExecutorsStore(),
			preambles: { refreshIfLoaded: vi.fn() },
			preambleSelections: { publish: vi.fn() },
			remoteSettings: { applySnapshot: vi.fn() },
			scheduledPrompts: { refreshIfLoaded: vi.fn() },
			snippets: { refreshIfLoaded: vi.fn() },
			ticketsInvalidations: new TicketsInvalidationHub(),
			chatSessions,
			workflows: { invalidate },
		});
		const initial = chatSessions.refreshChats();
		try {
			expect(requests).toHaveLength(1);
			fixture.send({ type: 'workflows-invalidated', revision: 2 });
			fixture.send({ type: 'workflows-invalidated', revision: 3 });
			expect(requests).toHaveLength(1);
			requests[0].resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-old')] }));
			await vi.waitFor(() => expect(requests).toHaveLength(2));
			requests[1].resolve(chatListResponse({ workflowRuns: [workflowSidebarRun('run-current')] }));
			await initial;
			await vi.waitFor(() => {
				expect(chatSessions.workflowRuns.map((run) => run.runId)).toEqual(['run-current']);
			});
			expect(chatSessions.sidebarOrder).toEqual(['run-current']);
			expect(invalidate).toHaveBeenCalledTimes(2);
		} finally {
			for (const request of requests) request.resolve(chatListResponse());
			unsubscribe();
			fixture.close();
		}
	});

	it('delivers validated pushes immediately without taking them from the conversation drain', () => {
		const fixture = openPushFixture();
		const parsed = vi.spyOn(events, 'parseServerWsMessage');
		const ticketsInvalidations = new TicketsInvalidationHub();
		const receivedTicket = vi.fn();
		const unsubscribeTicket = ticketsInvalidations.subscribe(receivedTicket);
		const targets = {
			apiProviders: { invalidate: vi.fn() },
			chatBoardInvalidations: { publish: vi.fn() },
			executors: new ExecutorsStore(),
			preambles: { refreshIfLoaded: vi.fn() },
			preambleSelections: { publish: vi.fn() },
			remoteSettings: { applySnapshot: vi.fn() },
			scheduledPrompts: { refreshIfLoaded: vi.fn() },
			snippets: { refreshIfLoaded: vi.fn() },
			ticketsInvalidations,
			chatSessions: { quietRefreshChats: vi.fn(async () => undefined) },
			workflows: { invalidate: vi.fn() },
		} satisfies Parameters<typeof subscribeWorkspaceEvents>[1];
		const unsubscribe = subscribeWorkspaceEvents(fixture.ws, targets);
		const cursor = createDrainCursor(fixture.ws);
		const onStatus = vi.fn();
		const status = new TranscriptSearchStatusController(fixture.ws, onStatus);
		status.start();
		const snapshot = makeSnapshot({ version: 2 });
		const frames = [
			new events.ApiProvidersInvalidatedMessage(),
			{ type: 'chat-boards-invalidated', revision: 7, reason: 'reordered' },
			{ type: 'executors-changed', executors: [localExecutor, remoteExecutor] },
			{ type: 'executors-changed', executors: [{ ...localExecutor, secret: 'private' }] },
			{ type: 'preambles-invalidated', reason: 'updated' },
			{ type: 'chat-preambles-invalidated', chatId: '1700000000000001', revision: 3 },
			{ type: 'scheduled-prompts-invalidated', reason: 'executed' },
			{ type: 'snippets-invalidated', reason: 'updated' },
			{ type: 'snippets-invalidated', reason: 'unknown' },
			{ type: 'tickets-invalidated', revision: 4 },
			{ type: 'tickets-invalidated', revision: -1 },
			{ type: 'tickets-invalidated', revision: 5, content: 'unexpected body' },
			{ type: 'workflows-invalidated', revision: 8 },
			{ type: 'workflows-invalidated', revision: -1 },
			{ type: 'workflows-invalidated', revision: 1.5 },
			{ type: 'workflows-invalidated', revision: 9, extra: true },
			{ type: 'settings-changed', settings: snapshot },
			{ type: 'settings-changed', settings: {} },
			{ type: 'transcript-search-status', status: {} },
		];
		try {
			fixture.send({
				type: 'chat-messages', chatId: '1700000000000001', transcriptViewId: 'view',
				firstOrdinal: 1, lastOrdinal: 0, messages: [], resendCandidates: [],
			});
			for (const frame of frames) fixture.send(frame);
			fixture.send({ type: 'unknown-event' });

			expect(parsed).toHaveBeenCalledTimes(frames.length + 2);
			expect(targets.apiProviders.invalidate).toHaveBeenCalledOnce();
			expect(targets.chatBoardInvalidations.publish).toHaveBeenCalledExactlyOnceWith({
				kind: 'catalog',
				revision: 7,
				reason: 'reordered',
			});
			expect(targets.executors.executors).toEqual([localExecutor, remoteExecutor]);
			expect(targets.preambles.refreshIfLoaded).toHaveBeenCalledOnce();
			expect(targets.preambleSelections.publish).toHaveBeenCalledExactlyOnceWith({
				kind: 'selection',
				chatId: '1700000000000001',
				revision: 3,
			});
			expect(targets.remoteSettings.applySnapshot).toHaveBeenCalledExactlyOnceWith(snapshot);
			expect(targets.scheduledPrompts.refreshIfLoaded).toHaveBeenCalledOnce();
			expect(targets.snippets.refreshIfLoaded).toHaveBeenCalledOnce();
			expect(receivedTicket).toHaveBeenCalledExactlyOnceWith({ kind: 'collection', revision: 4 });
			expect(targets.chatSessions.quietRefreshChats).toHaveBeenCalledOnce();
			expect(targets.workflows.invalidate).toHaveBeenCalledExactlyOnceWith();
			ticketsInvalidations.publishReconnect();
			expect(receivedTicket).toHaveBeenLastCalledWith({ kind: 'reconnect' });
			expect(onStatus).not.toHaveBeenCalled();
			expect(cursor.drain().map(({ data }) => data.type)).toEqual([
				'chat-messages',
				'api-providers-invalidated',
				'chat-boards-invalidated',
				'executors-changed',
				'preambles-invalidated',
				'chat-preambles-invalidated',
				'scheduled-prompts-invalidated',
				'snippets-invalidated',
				'tickets-invalidated',
				'workflows-invalidated',
				'settings-changed',
			]);
			expect(cursor.drain()).toEqual([]);

			unsubscribe();
			fixture.send({ type: 'snippets-invalidated', reason: 'updated' });
			fixture.send({ type: 'workflows-invalidated', revision: 11 });
			expect(targets.snippets.refreshIfLoaded).toHaveBeenCalledOnce();
			expect(targets.chatSessions.quietRefreshChats).toHaveBeenCalledOnce();
			expect(targets.workflows.invalidate).toHaveBeenCalledOnce();
		} finally {
			unsubscribe();
			unsubscribeTicket();
			cursor.cleanup();
			status.destroy();
			fixture.close();
			parsed.mockRestore();
		}
	});
});

describe('workspace workflow invalidation socket ordering', () => {
	it('delivers workflows-invalidated only from the current socket', () => {
		const original = globalThis.WebSocket;
		const sockets: TestSocket[] = [];
		class TestSocket extends EventTarget {
			static readonly CONNECTING = 0;
			static readonly OPEN = 1;
			static readonly CLOSED = 3;
			readyState = TestSocket.CONNECTING;
			onopen: (() => void) | null = null;
			onclose: ((event: { code: number; reason: string; wasClean: boolean }) => void) | null = null;
			onerror: (() => void) | null = null;
			onmessage: ((event: MessageEvent) => void) | null = null;

			constructor() {
				super();
				sockets.push(this);
			}

			open(): void {
				this.readyState = TestSocket.OPEN;
				this.onopen?.();
			}

			message(data: unknown): void {
				this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(data) }));
			}

			send(): void {}

			close(): void {
				this.readyState = TestSocket.CLOSED;
			}
		}
		Object.defineProperty(globalThis, 'WebSocket', {
			configurable: true,
			writable: true,
			value: TestSocket,
		});
		const ws = new WsConnection();
		const invalidate = vi.fn();
		const quietRefreshChats = vi.fn(async () => undefined);
		const unsubscribe = subscribeWorkspaceEvents(ws, {
			apiProviders: { invalidate: () => undefined },
			chatBoardInvalidations: { publish: () => undefined },
			executors: { applySnapshot: () => undefined },
			preambles: { refreshIfLoaded: async () => undefined },
			preambleSelections: { publish: () => undefined },
			remoteSettings: { applySnapshot: (snapshot) => snapshot },
			scheduledPrompts: { refreshIfLoaded: async () => undefined },
			snippets: { refreshIfLoaded: async () => undefined },
			ticketsInvalidations: { publish: () => undefined },
			chatSessions: { quietRefreshChats },
			workflows: { invalidate },
		});
		try {
			ws.connect(null, true);
			sockets[0].open();
			const staleMessage = sockets[0].onmessage;
			sockets[0].message({ type: 'workflows-invalidated', revision: 3 });
			expect(invalidate).toHaveBeenCalledExactlyOnceWith();
			expect(quietRefreshChats).toHaveBeenCalledOnce();

			ws.connect(null, true);
			sockets[1].open();
			staleMessage?.(
				new MessageEvent('message', {
					data: JSON.stringify({ type: 'workflows-invalidated', revision: 4 }),
				}),
			);
			sockets[0].message({ type: 'workflows-invalidated', revision: 5 });
			expect(invalidate).toHaveBeenCalledTimes(1);

			sockets[1].message({ type: 'workflows-invalidated', revision: 6 });
			expect(invalidate).toHaveBeenCalledTimes(2);
			expect(quietRefreshChats).toHaveBeenCalledTimes(2);

			unsubscribe();
			sockets[1].message({ type: 'workflows-invalidated', revision: 7 });
			expect(invalidate).toHaveBeenCalledTimes(2);
			expect(quietRefreshChats).toHaveBeenCalledTimes(2);
		} finally {
			unsubscribe();
			ws.disconnect();
			Object.defineProperty(globalThis, 'WebSocket', {
				configurable: true,
				writable: true,
				value: original,
			});
		}
	});
});
