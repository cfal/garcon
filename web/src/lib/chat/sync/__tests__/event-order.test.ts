import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { expect, it, vi } from 'vitest';
import { emptyChatExecutionControlState } from '$shared/chat-execution-control';
import { ConversationLifecycleRegistry } from '../../conversation/conversation-lifecycle-registry.svelte.js';
import { ConversationTurnReplies } from '../../conversation/conversation-turn-replies.js';
import { openPushFixture } from '$lib/ws/__tests__/push-fixture.js';
import { ChatProcessingReconciler } from '../chat-processing-reconciler.svelte.js';
import { ConversationEvents, type ConversationEvent } from '../conversation-events.js';
import RouterIntegrationHost from './RouterIntegrationHost.svelte';
import { createStores } from './router-stores';

const timestamp = '2026-01-01T00:00:00.000Z';
const chatId = 'chat-a';
const turnId = 'turn';
const transcriptViewId = 'view';
const all = (operations: string) => [operations, operations, operations] as const;
const events = {
	'chat-messages': [{
		transcriptViewId, firstOrdinal: 1, lastOrdinal: 1, resendCandidates: [],
		messages: [{ ordinal: 1, message: { type: 'assistant-message', timestamp, content: 'text' } }],
	}, 'preview read lastRead rows', 'preview rows', 'preview rows'],
	'chat-transcript-replaced': [{ previousTranscriptViewId: 'old', transcriptViewId, lastOrdinal: 1 },
		'refresh removeFeed pendingPrompts stale load', 'refresh removeFeed pendingPrompts stale load', 'refresh removeFeed pendingPrompts stale'],
	'chat-transient-feed-mutation': [{ serverInstanceId: 'server', transcriptViewId, transientRevision: 1,
		mutation: { kind: 'clear-run', runId: 'run' } }, ...all('mutation')],
	'agent-run-finished': [{ turnId, outcome: 'finished' }, 'status turnPrompts terminal', 'terminal', 'terminal'],
	'agent-run-failed': [{ turnId, error: 'failure' }, ...all('status notice pendingPrompts terminal')],
	'chat-processing-updated': [{ phase: null }, ...all('processing phase stopped turnPrompts')],
	'chat-session-stopped': [{ intent: 'stop', outcome: 'interrupt-requested' }, 'local stopped', 'stopped', 'stopped'],
	'chat-session-created': [{}, ...all('refresh')],
	'chat-execution-control-updated': [{ control: emptyChatExecutionControlState('server') }, ...all('control')],
	'chat-operational-notice': [{ timestamp, noticeType: 'info', content: 'notice' }, ...all('notice')],
	'ws-fault': [{ error: 'error' }, ...all('notice')],
	'chat-title-updated': [{ title: 'title' }, ...all('patch')],
	'chat-activity-updated': [{ activityStatus: 'working' }, ...all('patch')],
	'chat-project-path-updated': [{ projectPath: '/new', effectiveProjectKey: '/new', previousProjectPath: '/old' }, ...all('patch')],
	'chat-session-deleted': [{}, 'removeFeed pendingPrompts navigate delete refresh clear remove',
		'removeFeed pendingPrompts delete refresh clear remove', 'removeFeed pendingPrompts delete refresh clear remove'],
	'chat-read-updated-v1': [{ lastReadAt: timestamp }, ...all('lastRead')],
	'chat-list-refresh-requested': [{ reason: 'metadata-repaired', chatId: null }, ...all('refresh')],
} satisfies Record<ConversationEvent['type'] | 'chat-processing-updated', [object, string, string, string]>;

for (const [type, [fields, selected, otherWindow, background]] of Object.entries(events)) {
	it.each([
		['selected', selected],
		['hidden', type === 'chat-messages' ? 'preview rows' : selected],
		['other window', otherWindow],
		['background', background],
	])(
		type + ' in %s', (position, expected) => {
			vi.spyOn(document, 'visibilityState', 'get').mockReturnValue(position === 'hidden' ? 'hidden' : 'visible');
			const socket = openPushFixture();
			const stream = new ConversationEvents(socket.ws);
			const stores = createStores();
			const { sessions, conversationUi: ui, panels } = stores;
			const target = position === 'selected' || position === 'hidden' ? chatId : 'chat-b';
			panels.panelsForChat = () => position === 'background' ? [] : [{}];
			const processing = new ChatProcessingReconciler(socket.ws, { ...sessions, processingPhase: () => null });
			const registry = new ConversationLifecycleRegistry({
				sessions: { processingPhase: () => null }, processing, conversationUi: ui,
			});
			stores.lifecycles = registry;
			const host = render(RouterIntegrationHost, { stream, stores });
			const registryCalls = {
				terminal: vi.spyOn(ConversationTurnReplies.prototype, 'recordTerminal'),
				stopped: vi.spyOn(ConversationTurnReplies.prototype, 'recordStopped'),
			};
			const reconcilerCalls = {
				processing: sessions.applyProcessingEvent,
				phase: vi.spyOn(registry, 'applyProcessingPhase'),
			};
			const routerCalls = {
				preview: sessions.patchPreview, read: stores.readReceiptOutbox.enqueue, rows: panels.applyCommittedBatch,
				refresh: sessions.quietRefreshChats, removeFeed: vi.spyOn(ui, 'removeTransientFeed'),
				stale: panels.handleViewReplacement, load: panels.loadChatSnapshot,
				mutation: vi.spyOn(ui, 'applyTransientFeedMutation').mockReturnValue({ kind: 'duplicate' }),
				status: vi.spyOn(registry, 'clearTurnStatus'), notice: panels.appendServerNotice, local: panels.appendLocalNotice,
				control: vi.spyOn(ui, 'setExecutionControlFromLiveUpdate'), patch: sessions.patchChat,
				navigate: sessions.setSelectedChatId, delete: sessions.applyServerDeletion,
				clear: stores.clearDeletedChat, remove: panels.removeChat,
				lastRead: sessions.patchLastReadAt, pendingPrompts: vi.spyOn(ui, 'clearPendingPermissionsForChat'),
			};
			const calls = { ...registryCalls, ...reconcilerCalls, ...routerCalls, turnPrompts: vi.spyOn(ui, 'clearTurnPermissionRequestsForChat') };
			try {
				socket.open();
				socket.send({ type, chatId: target, ...fields });
				flushSync();
				const ordered = Object.entries(calls).flatMap(([name, fn]) => {
					if (!vi.isMockFunction(fn)) throw new Error(name);
					return fn.mock.invocationCallOrder.map((order, index) => {
						const first = fn.mock.calls[index][0];
						const id = first && typeof first === 'object' ? first.chatId : first;
						return { name, id, order };
					});
				});
				const expectedIds: Record<string, string | undefined> = {
					refresh: undefined, navigate: 'chat-b', local: chatId,
					...(type === 'ws-fault' ? { notice: chatId } : {}),
				};
				expect(ordered.sort((a, b) => a.order - b.order).map(({ name, id }) => ({ name, id })))
					.toEqual(expected.split(' ').map(name => ({ name, id: name in expectedIds ? expectedIds[name] : target })));
				if (type.startsWith('agent-run-')) {
					expect(registryCalls.terminal).toHaveBeenCalledExactlyOnceWith(target, turnId);
				}
			} finally {
				host.unmount();
				registry.destroy();
				processing.destroy();
				stream.destroy();
				socket.close();
				vi.restoreAllMocks();
			}
		},
	);
}
