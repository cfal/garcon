import { describe, expect, it, vi } from 'vitest';
import { WorkflowSidebar } from '$lib/workflows/runs/workflow-sidebar.svelte.js';
import type { WorkflowSidebarResponse } from '$shared/workflow-types';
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
	it('refreshes owned descendants on registry pushes without a workflow revision', async () => {
		const fixture = openPushFixture();
		const requests: PromiseWithResolvers<WorkflowSidebarResponse>[] = [];
		const sidebar = new WorkflowSidebar(() => {
			const request = Promise.withResolvers<WorkflowSidebarResponse>();
			requests.push(request);
			return request.promise;
		});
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
			workflows: { invalidate: vi.fn(), sidebar },
		});
		const chatId = '1700000000000001';
		const response = (ownedChatIds: string[]): WorkflowSidebarResponse => ({
			revision: 1,
			runIds: ['run'],
			hasMoreTerminal: false,
			orders: { normal: [], pinned: [], archived: ['run'] },
			runs: [
				{
					runId: 'run',
					name: 'Archived',
					status: 'completed',
					origin: { kind: 'manual' },
					updatedAt: '2026-12-11T00:00:00Z',
					journalVersion: 1,
					attention: { running: 0, awaitingDecision: 0, failed: 0, unknown: 0, budgetLimited: 0 },
					hasUnresolvedAttempts: false,
					links: [],
					linksTruncated: false,
					projectPath: '/project',
					executorId: 'local',
					isArchived: true,
					isPinned: false,
					childChatIds: ['parent'],
					ownedChatIds,
				},
			],
		});
		try {
			sidebar.setOwner('workspace');
			sidebar.setVisible(true);
			sidebar.setConnected(true);
			requests[0].resolve(response(['parent']));
			await vi.waitFor(() => expect(sidebar.loading).toBe(false));
			const added = { type: 'chat-list-refresh-requested', reason: 'chat-added', chatId };
			fixture.send({ type: 'chat-session-created', chatId });
			expect(sidebar.ownershipPending).toBe(true);
			fixture.send(added);
			expect(sidebar.ownershipPending).toBe(true);
			await Promise.resolve();
			expect(requests).toHaveLength(2);
			requests[1].resolve(response(['parent', chatId]));
			await vi.waitFor(() => expect(sidebar.ownershipPending).toBe(false));
			expect(sidebar.snapshot?.runs[0].ownedChatIds).toEqual(['parent', chatId]);
			const order = sidebar.refreshOrder();
			await Promise.resolve();
			fixture.send({ type: 'chat-session-deleted', chatId });
			expect(sidebar.ownershipPending).toBe(true);
			requests[2].resolve(response(['parent', chatId]));
			expect(await order).toBe(true);
			expect(sidebar.stale).toBe(false);
			await vi.waitFor(() => expect(requests).toHaveLength(4));
			expect(sidebar.ownershipPending).toBe(true);
			expect(sidebar.snapshot?.runs[0].ownedChatIds).toEqual(['parent', chatId]);
			requests[3].resolve(response(['parent']));
			await vi.waitFor(() => expect(sidebar.ownershipPending).toBe(false));
			expect(sidebar.snapshot?.runs[0].ownedChatIds).toEqual(['parent']);
		} finally {
			unsubscribe();
			sidebar.dispose();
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
			workflows: {
				invalidate: vi.fn(),
				sidebar: { refreshRegistry: vi.fn(), refreshOrder: vi.fn(async () => true) },
			},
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
			...[
				'chat-added',
				'parent-updated',
				'tags-updated',
				'chats-reordered',
				'pinned-toggled',
				'archive-toggled',
			].map((reason) => ({
				type: 'chat-list-refresh-requested',
				reason,
				chatId: '1700000000000001',
			})),
			{ type: 'workflows-invalidated', revision: 8 },
			{ type: 'workflows-invalidated', revision: -1 },
			{ type: 'workflows-invalidated', revision: 1.5 },
			{ type: 'workflows-invalidated', revision: 9, extra: true },
			{ type: 'settings-changed', settings: snapshot },
			{ type: 'settings-changed', settings: {} },
			{ type: 'transcript-search-status', status: {} },
		];
		try {
			fixture.send({ type: 'chat-messages', chatId: '1700000000000001', messages: [] });
			for (const frame of frames) fixture.send(frame);
			fixture.send({ type: 'unknown-event' });

			expect(parsed).toHaveBeenCalledTimes(frames.length);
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
			expect(targets.workflows.sidebar.refreshOrder).toHaveBeenCalledTimes(3);
			expect(targets.workflows.sidebar.refreshRegistry).toHaveBeenCalledOnce();
			expect(targets.workflows.invalidate).toHaveBeenCalledExactlyOnceWith(8);
			ticketsInvalidations.publishReconnect();
			expect(receivedTicket).toHaveBeenLastCalledWith({ kind: 'reconnect' });
			expect(onStatus).not.toHaveBeenCalled();
			expect(cursor.drain().map(({ data }) => data.type)).toEqual([
				'chat-messages',
				...frames.map(({ type }) => type),
				'unknown-event',
			]);
			expect(cursor.drain()).toEqual([]);

			unsubscribe();
			fixture.send({ type: 'snippets-invalidated', reason: 'updated' });
			fixture.send({ type: 'workflows-invalidated', revision: 11 });
			expect(targets.snippets.refreshIfLoaded).toHaveBeenCalledOnce();
			fixture.send({
				type: 'chat-list-refresh-requested',
				reason: 'chats-reordered',
				chatId: '1700000000000001',
			});
			expect(targets.workflows.sidebar.refreshOrder).toHaveBeenCalledTimes(3);
			expect(targets.workflows.sidebar.refreshRegistry).toHaveBeenCalledOnce();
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
			workflows: {
				invalidate,
				sidebar: { refreshRegistry: vi.fn(), refreshOrder: vi.fn(async () => true) },
			},
		});
		try {
			ws.connect(null, true);
			sockets[0].open();
			const staleMessage = sockets[0].onmessage;
			sockets[0].message({ type: 'workflows-invalidated', revision: 3 });
			expect(invalidate).toHaveBeenCalledExactlyOnceWith(3);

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
			expect(invalidate).toHaveBeenLastCalledWith(6);

			unsubscribe();
			sockets[1].message({ type: 'workflows-invalidated', revision: 7 });
			expect(invalidate).toHaveBeenCalledTimes(2);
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
