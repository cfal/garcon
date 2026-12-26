import { queuedComposerOwner } from '../../conversation/effective-agent-owner.js';
import { ChatSessionsStore } from '../../sessions/chat-sessions.svelte.js';
import { renderRouterWithRawMessages } from '$lib/chat/sync/__tests__/conversation-events-fixture';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { emptyChatExecutionControlState } from '$shared/chat-execution-control';
import type { ChatSyncPorts } from '../ports.js';
import type { ActiveTranscriptPort } from '../../transcript/active-transcript-port.js';
import { handlePlanModeMessages } from '../handlers/plan-mode.js';
import { AgentState } from '../../conversation/agent-state.svelte';
import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import { ConversationUiState } from '$lib/chat/conversation/conversation-ui-state.svelte.js';
import type { ChatSessionRecord } from '$lib/chat/sessions/chat-session-types';
import type { TranscriptMessage } from '$shared/chat-view';
import { AssistantMessage, UserMessage, EnterPlanModeToolUseMessage } from '$shared/chat-types';
import { ConversationPanelRegistry, type ConversationPanelDescriptor } from '../../conversation/conversation-panel-registry.svelte.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import { getChatMessages, getCombinedChatMessages } from '$lib/api/chats.js';
import { CurrentConversationPanelTranscript } from '../../conversation/current-conversation-panel-transcript.js';
import { OverlayBackedTranscript } from '$lib/chat/transcript/__tests__/transcript-fixture.js';

vi.mock('$lib/api/chats.js', () => ({ getChatMessages: vi.fn(), getCombinedChatMessages: vi.fn() }));

vi.mock('$app/navigation', () => ({
	goto: vi.fn(),
}));

function chatRecord(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		id: 'chat-1',
		projectPath: '/repo',
		orderGroup: 'normal',
		title: 'Chat 1',
		agentId: 'claude',
		model: 'opus',
		permissionMode: 'default',
		thinkingMode: 'none',
		agentSettings: { ownerId: 'claude', schemaVersion: 1, values: {} },
		createdAt: null,
		lastActivityAt: null,
		lastReadAt: null,
		isPinned: false,
		isArchived: false,
		isProcessing: false,
		processingPhase: null,
		isUnread: false,
		activityStatus: null,
		canReloadFromNativeHistory: false,
		status: 'running',
		tags: [],
		...overrides,
		parentChatId: overrides.parentChatId ?? null,
		lineage: overrides.lineage ?? null,
		agentOwnershipEpoch: overrides.agentOwnershipEpoch ?? null,
	};
}

function depsFor(
	selectedChat: ChatSessionRecord | null,
	overlays = new ConversationTranscriptOverlayStore(),
	combineMessages = false,
): ChatSyncPorts & {
	panels: ConversationPanelRegistry;
	chatState: ActiveTranscriptPort & { discardChat(chatId: string): void };
} {
	const lifecycle = new ConversationLifecycleState();
	const lifecycleByChatId = new Map<string, ConversationLifecycleState>();
	if (selectedChat) {
		lifecycle.setCurrentChatId(selectedChat.id);
		lifecycleByChatId.set(selectedChat.id, lifecycle);
	}
	const lifecycleForChat = (chatId: string) => {
		const existing = lifecycleByChatId.get(chatId);
		if (existing) return existing;
		const created = new ConversationLifecycleState();
		created.setCurrentChatId(chatId);
		lifecycleByChatId.set(chatId, created);
		return created;
	};
	const chatState = Object.assign(new OverlayBackedTranscript(), {
		discardChat: vi.fn(),
	});
	const panels = new ConversationPanelRegistry({
		cache: chatState.transcriptCache,
		combineMessages,
		overlays,
		lifecycle: {
			forChat: lifecycleForChat,
			remove: (chatId) => lifecycleByChatId.delete(chatId),
		},
		getComposerAnchorSurfaceId: () => null,
		getSelectedChatId: () => selectedChat?.id ?? null,
	});
	return {
		lifecycles: { recordTurnEnded: vi.fn(), recordStopped: vi.fn(), clearTurnStatus: vi.fn() },
		sessions: {
			byId: selectedChat ? { [selectedChat.id]: selectedChat } : {},
			selectedChat,
			selectedChatId: selectedChat?.id ?? null,
			order: selectedChat ? [selectedChat.id] : [],
			patchPreview: vi.fn(),
			patchActivity: vi.fn(),
			patchChat: vi.fn(),
			patchLastReadAt: vi.fn(),
			applyServerDeletion: vi.fn(),
			setSelectedChatId: vi.fn(),
			isChatProcessing: (chatId) => chatId === selectedChat?.id && selectedChat.isProcessing,
			quietRefreshChats: vi.fn(),
		},
		chatState,
		agentState: new AgentState(),
		lifecycle,
		conversationUi: new ConversationUiState(),
		readReceiptOutbox: { enqueue: vi.fn() },
		panels,
		clearDeletedChat: vi.fn(),
	};
}

function entry(ordinal: number, content: string): TranscriptMessage {
	return {
		ordinal,
		message: new UserMessage('2026-01-01T00:00:00.000Z', content),
	};
}

function replaceView(deps: ChatSyncPorts) {
	renderRouterWithRawMessages([{
		type: 'chat-transcript-replaced', chatId: 'chat-1', previousTranscriptViewId: 'view-1',
		transcriptViewId: 'view-2', lastOrdinal: 1,
	}], deps).unmount();
}

function page(transcriptViewId: string) {
	return {
		chatId: 'chat-1', historyState: { kind: 'complete' as const }, transcriptViewId,
		messages: [entry(1, transcriptViewId)], lastOrdinal: 1, pageOldestOrdinal: 1,
		pageNewestOrdinal: 1, nextBeforeOrdinal: null, hasMore: false, limit: 50,
		resendCandidates: [],
	};
}

describe('chat sync with shared panels', () => {
	beforeEach(() => {
		localStorage.clear();
		vi.mocked(getChatMessages).mockReset();
		vi.mocked(getCombinedChatMessages).mockReset();
	});

	it.each([false, true])('routes a notice during combined transcript activation (pending row: %s)', async pendingRow => {
		const chatId = 'chat-1';
		const overlays = new ConversationTranscriptOverlayStore();
		const deps = depsFor(chatRecord(), overlays, true);
		const history = Promise.withResolvers<Awaited<ReturnType<typeof getCombinedChatMessages>>>();
		vi.mocked(getCombinedChatMessages).mockReturnValue(history.promise);
		deps.panels.reconcile([{
			surfaceId: 'chat-view:window-left', chatId, presentation: 'window-left',
			windowId: 'window-left', snapshotAdmission: 'admitted',
		}]);
		const activation = deps.panels.loadChatSnapshot(chatId);
		expect(getCombinedChatMessages).toHaveBeenCalled();
		const row = {
			type: 'chat-messages', chatId, transcriptViewId: 'view', firstOrdinal: 1, lastOrdinal: 1,
			messages: [entry(1, 'history')], resendCandidates: [],
		};
		const notice = {
			type: 'chat-operational-notice', chatId, timestamp: '2026-01-01T00:00:00.000Z',
			noticeType: 'info', content: 'startup notice',
		};
		const host = renderRouterWithRawMessages(pendingRow ? [row, notice] : [notice], deps);
		try {
			const transcript = deps.panels.panel('chat-view:window-left')!.transcript;
			expect(overlays.noticeRevisionFor(chatId)).toBe(1);
			expect(transcript.localNotices).toHaveLength(pendingRow ? 0 : 1);
			history.resolve({
				chatId, historyState: { kind: 'complete' }, transcriptViewId: 'view', direction: 'backward',
				lastOrdinal: 1, watermarkOrdinal: 1, anchorsRemaining: 0, startOrdinal: 1, endOrdinal: 2,
				messages: row.messages, resendCandidates: [], pageStatus: 'exhausted',
			});
			await activation;
			expect(transcript.entries).toHaveLength(1);
			expect(transcript.localNotices).toHaveLength(pendingRow ? 0 : 1);
		} finally {
			host.unmount();
			deps.panels.destroy();
		}
	});

	it.each(['rows first', 'control first'])('keeps pending steer notices through live output and replay (%s)', order => {
		const overlays = new ConversationTranscriptOverlayStore();
		const deps = depsFor(chatRecord(), overlays);
		const { panels } = deps;
		const chatId = 'chat-1';
		const transcriptViewId = 'view';
		const timestamp = '2026-01-01T00:00:00.000Z';
		panels.transcriptCache.replace(chatId, transcriptViewId, [entry(1, 'start')], 1, null);
		deps.conversationUi = new ConversationUiState(undefined,
			(id, kind, text) => panels.appendLocalNotice(id, kind, text, 'steer'));
		deps.conversationUi.setExecutionControlFromRefresh(chatId, emptyChatExecutionControlState('server'));
		const control = emptyChatExecutionControlState('server');
		control.version = 1;
		control.queue.recentlyDispatched.push({
			entryId: 'guidance', revision: 1, steerOutcome: 'not-sent', dispatchedAt: timestamp,
		});
		const update = { type: 'chat-execution-control-updated', chatId, control };
		const rows = { type: 'chat-messages', chatId, transcriptViewId, firstOrdinal: 2, lastOrdinal: 2,
			messages: [entry(2, 'guidance')], resendCandidates: [] };
		const events = order === 'rows first' ? [rows, update] : [update, rows];
		const host = renderRouterWithRawMessages(events, deps);
		try {
			const overlay = overlays.forChat(chatId);
			expect(overlay.notices).toMatchObject([{ noticeType: 'error' }]);
			const live = [{ ordinal: 3, message: new AssistantMessage(timestamp, 'response') }];
			expect(panels.applyCommittedBatch({
				chatId, transcriptViewId, messages: live, firstOrdinal: 3, lastOrdinal: 3, resendCandidates: [],
				noticeRevision: panels.noticeRevisionFor(chatId),
			}).kind).toBe('applied');
			const token = panels.beginReconnectReplay(chatId, transcriptViewId);
			expect(panels.applyReconnectReplayPage(token, chatId, {
				transcriptViewId, firstOrdinal: 4, lastOrdinal: 4, resendCandidates: [],
				messages: [{ ordinal: 4, message: new AssistantMessage(timestamp, 'replayed') }],
				noticeRevision: panels.noticeRevisionFor(chatId),
			})).toBe('applied');
			expect(panels.finishReconnectReplay(token, chatId)).toBe('applied');
			expect(overlay.notices).toMatchObject([{ noticeType: 'error' }]);
		} finally {
			host.unmount();
			panels.destroy();
		}
	});

	it('keeps the pinned default composer when patching the matching running chat to plan', () => {
		const chat = chatRecord();
		const deps = depsFor(chat);
		const sessions = new ChatSessionsStore();
		sessions.byId = { [chat.id]: chat };
		sessions.selectedChatId = chat.id;
		deps.sessions = sessions;
		deps.agentState.permissionMode = 'default';
		const control = emptyChatExecutionControlState('server');
		control.queue.entries.push({
			id: 'pinned', kind: 'turn', content: 'queued', revision: 1, attachments: [],
			createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
			owner: { agentId: 'claude', executorId: 'local', model: 'opus', permissionMode: 'default' },
		});
		deps.conversationUi.setExecutionControlFromRefresh(chat.id, control);
		expect(queuedComposerOwner(control, sessions.byId[chat.id])).toBeNull();
		handlePlanModeMessages({ chatId: chat.id, messages: [new EnterPlanModeToolUseMessage('', 'tool')] }, deps);
		expect(sessions.byId[chat.id].permissionMode).toBe('plan');
		expect(queuedComposerOwner(control, sessions.byId[chat.id])?.permissionMode).toBe('default');
		expect(deps.agentState.permissionMode).toBe('default');
		deps.panels.destroy();
	});

	it('routes plan mode to the running owner without changing the pending selection', () => {
		const deps = depsFor(chatRecord({ permissionMode: 'acceptEdits' }));
		const selection = {
			agentId: 'codex', executorId: 'local', model: 'synthetic',
			modelProtocol: null, apiProviderId: null, modelEndpointId: null,
			permissionMode: 'default' as const, thinkingMode: 'none' as const,
			agentSettings: { ownerId: 'codex', schemaVersion: 1, values: {} },
		};
		deps.conversationUi.pendingAgentHandoffs.set('chat-1', {
			selection, request: { target: selection, expectedAgentOwnershipEpoch: 'epoch' },
		});
		deps.agentState.permissionMode = 'default';
		const begin = vi.spyOn(deps.conversationUi, 'beginPlanModeForChat');
		handlePlanModeMessages({ chatId: 'chat-1', messages: [new EnterPlanModeToolUseMessage('', 'tool')] }, deps);
		expect(begin).toHaveBeenCalledWith('chat-1', 'acceptEdits');
		expect(deps.sessions.patchChat).toHaveBeenCalledWith('chat-1', { permissionMode: 'plan' });
		expect(deps.agentState.permissionMode).toBe('default');
	});

	it('updates background plan mode without mutating selected composer settings', () => {
		const deps = depsFor(chatRecord());
		deps.sessions.byId['chat-2'] = chatRecord({ id: 'chat-2', permissionMode: 'acceptEdits' });
		deps.agentState.permissionMode = 'default';

		const begin = vi.spyOn(deps.conversationUi, 'beginPlanModeForChat');
		handlePlanModeMessages({ chatId: 'chat-2', messages: [new EnterPlanModeToolUseMessage('', 'tool')] }, deps);
		expect(begin).toHaveBeenCalledWith('chat-2', 'acceptEdits');
		expect(deps.sessions.patchChat).toHaveBeenCalledWith('chat-2', { permissionMode: 'plan' });
		expect(deps.agentState.permissionMode).toBe('default');
	});

	it('applies background transcripts through the shared transcript cache', () => {
		const deps = depsFor(chatRecord());
		deps.chatState.transcriptCache.replace('chat-2', 'generation-2', [entry(1, 'one')], 1, null);

		renderRouterWithRawMessages([{
			type: 'chat-messages', chatId: 'chat-2', transcriptViewId: 'generation-2',
			firstOrdinal: 2, lastOrdinal: 2, messages: [entry(2, 'two')], resendCandidates: [],
		}], deps).unmount();
		expect(
			deps.chatState.transcriptCache.get('chat-2')?.messages.map((item) => item.ordinal),
		).toEqual([1, 2]);
		deps.panels.destroy();
		deps.chatState.transcriptCache.flush();
	});

	it('reads a selected but unrendered chat cursor from the shared panel cache', () => {
		const deps = depsFor(chatRecord());
		deps.chatState.transcriptCache.replace(
			'chat-1',
			'generation-cached',
			[entry(1, 'cached')],
			1,
			null,
		);

		expect(deps.panels.transcriptCache.readAppliedCursor('chat-1')).toMatchObject({
			transcriptViewId: 'generation-cached',
			lastOrdinal: 1,
		});
		deps.panels.destroy();
		deps.chatState.transcriptCache.flush();
	});

	it('does not create tail-only background transcripts before a rendered-panel recovery', () => {
		const deps = depsFor(chatRecord());

		renderRouterWithRawMessages([{
			type: 'chat-messages', chatId: 'chat-2', transcriptViewId: 'generation-2',
			firstOrdinal: 4, lastOrdinal: 4, messages: [entry(4, 'tail')], resendCandidates: [],
		}], deps).unmount();
		expect(deps.chatState.transcriptCache.get('chat-2')).toBeNull();
		deps.panels.destroy();
		deps.chatState.transcriptCache.flush();
	});

	it('passes preview timestamps through to the sessions store', () => {
		const deps = depsFor(chatRecord());

		renderRouterWithRawMessages([{
			type: 'chat-messages', chatId: 'chat-1', transcriptViewId: 'view', firstOrdinal: 1, lastOrdinal: 1,
			messages: [{ ordinal: 1, message: new AssistantMessage('2026-02-25T12:00:00.000Z', 'Preview') }], resendCandidates: [],
		}], deps).unmount();

		expect(deps.sessions.patchPreview).toHaveBeenCalledWith(
			'chat-1',
			'Preview',
			'2026-02-25T12:00:00.000Z',
		);
	});

	it('discards the shared draft when the server deletes a chat', () => {
		const deps = depsFor(chatRecord());
		const discardChat = vi.fn();
		deps.chatDrafts = { discardChat };

		renderRouterWithRawMessages([{ type: 'chat-session-deleted', chatId: 'chat-1' }], deps).unmount();

		expect(deps.chatState.discardChat).toHaveBeenCalledWith('chat-1');
		expect(discardChat).toHaveBeenCalledWith('chat-1');
	});

	it.each(['rendered', 'not-yet-rendered'])('fences fallback activation before recovering a %s replacement view', async (presentation) => {
		const deps = depsFor(chatRecord());
		const cache = deps.panels.transcriptCache;
		deps.chatState = new CurrentConversationPanelTranscript({
			panels: deps.panels,
			getSelectedChatId: () => 'chat-1',
		});
		cache.replace('chat-1', 'view-1', page('view-1').messages, 1, null);
		deps.chatState.activateChat('chat-1');
		let resolve!: (response: ReturnType<typeof page>) => void;
		vi.mocked(getChatMessages).mockReturnValueOnce(new Promise(done => { resolve = done; }));
		try {
			const activation = deps.chatState.loadMessages('chat-1', { purpose: 'activation' });
			const panels: ConversationPanelDescriptor[] = [{
				surfaceId: 'chat-view:window-left', chatId: 'chat-1', presentation: 'window-left',
				windowId: 'window-left', snapshotAdmission: 'admitted',
			}];
			if (presentation === 'rendered') deps.panels.reconcile(panels);
			vi.mocked(getChatMessages).mockResolvedValueOnce(page('view-2'));
			replaceView(deps);
			if (presentation !== 'rendered') deps.panels.reconcile(panels);
			await deps.panels.loadChatSnapshot('chat-1');
			const panel = deps.panels.panel('chat-view:window-left')!;
			expect(panel.transcript.transcriptViewId).toBe('view-2');
			resolve(page('view-1'));
			await activation;
			expect(panel.transcript.transcriptViewId).toBe('view-2');
			expect(cache.get('chat-1')?.transcriptViewId).toBe('view-2');
			expect(panel.transcript.entries).toEqual(page('view-2').messages);
		} finally {
			deps.panels.destroy();
			cache.flush();
		}
	});

	it('clears rejected optimistic input after replacement while its panel is unmounted', async () => {
		const deps = depsFor(chatRecord());
		const cache = deps.panels.transcriptCache;
		deps.chatState = new CurrentConversationPanelTranscript({
			panels: deps.panels,
			getSelectedChatId: () => deps.sessions.selectedChatId,
		});
		cache.replace('chat-1', 'view-1', page('view-1').messages, 1, null);
		const panels: ConversationPanelDescriptor[] = [{
			surfaceId: 'chat-view:window-left', chatId: 'chat-1', presentation: 'window-left',
			windowId: 'window-left', snapshotAdmission: 'admitted',
		}];
		try {
			deps.panels.reconcile(panels);
			deps.chatState.upsertOptimisticUserInput({
				chatId: 'chat-1', clientMessageId: 'input-1', content: 'pending input',
				createdAt: '2026-01-01T00:00:00.000Z', delivery: 'pending',
			});
			expect(deps.panels.overlayFor('chat-1')?.optimisticInputs).toHaveLength(1);
			deps.panels.reconcile([]);
			deps.chatState.activateChat(null);
			replaceView(deps);
			deps.chatState.clearOptimisticUserInput('chat-1', 'input-1');
			vi.mocked(getChatMessages).mockResolvedValueOnce(page('view-2'));
			deps.panels.reconcile(panels);
			await deps.panels.loadChatSnapshot('chat-1');
			const panel = deps.panels.panel('chat-view:window-left')!;
			expect(panel.transcript.transcriptViewId).toBe('view-2');
			expect(panel.transcript.visibleOptimisticInputs).toHaveLength(0);
			expect(deps.panels.overlayFor('chat-1')?.optimisticInputs).toHaveLength(0);
		} finally {
			deps.panels.destroy();
			cache.flush();
		}
	});

	it('maps remote chat deletion to workspace presentation cleanup', () => {
		const deps = depsFor(chatRecord());

		renderRouterWithRawMessages([{ type: 'chat-session-deleted', chatId: 'chat-1' }], deps).unmount();

		expect(deps.clearDeletedChat).toHaveBeenCalledWith('chat-1');
	});
});
