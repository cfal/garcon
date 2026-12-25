import { untrack } from 'svelte';
import type { ChatMessagesMessage } from '$shared/ws-events';
import type { ResendCandidate, TranscriptMessage } from '$shared/chat-view';
import type { ConversationEvent, ConversationEvents } from './conversation-events.js';
import type { ChatSyncPorts } from './ports.js';
import { applyChatMessageBatchActivity } from '../sessions/chat-message-batch-activity.js';
import { getChatSnapshot } from '$lib/api/chats.js';
import { handleAgentComplete, handleAgentError } from './handlers/lifecycle';
import { handlePlanModeMessages } from './handlers/plan-mode';
import { handlePermissionLifecycleFromBatch } from './handlers/permissions';
import { handleExecutionControlUpdated } from './handlers/queue';
import { operationalNoticeContent } from './handlers/operational-notice';
import { handleChatCreated, handleChatAborted, handleWsError } from './handlers/chat';
import {
	handleChatTitle,
	handleChatDeleted,
	handleChatReadUpdated,
	handleChatProjectPathUpdated,
	handleChatListInvalidated,
} from './handlers/sidebar';

function reload(panels: Pick<ChatSyncPorts['panels'], 'loadChatSnapshot'>, chatId: string) {
	void panels.loadChatSnapshot(chatId).catch(error => console.error('Failed to recover the chat snapshot', error));
}

export function createChatMessagesAccumulator(
	panels: Pick<ChatSyncPorts['panels'], 'applyCommittedBatch' | 'noticeRevisionFor' | 'loadChatSnapshot'>,
) {
	let pendingMessages: TranscriptMessage[] = [];
	let pendingTranscriptViewId = '';
	let pendingChatId = '';
	let pendingFirstOrdinal = 0;
	let pendingLastOrdinal = 0;
	let pendingResendCandidates: ResendCandidate[] = [];
	let hasPending = false;

	return {
		enqueue(msg: ChatMessagesMessage) {
			if (
				hasPending &&
				(msg.transcriptViewId !== pendingTranscriptViewId ||
					msg.chatId !== pendingChatId ||
					msg.firstOrdinal > pendingLastOrdinal + 1)
			) {
				this.flush();
			}
			if (!hasPending) pendingFirstOrdinal = msg.firstOrdinal;
			hasPending = true;
			pendingTranscriptViewId = msg.transcriptViewId;
			pendingChatId = msg.chatId;
			pendingLastOrdinal = Math.max(pendingLastOrdinal, msg.lastOrdinal);
			pendingResendCandidates = msg.resendCandidates;
			pendingMessages.push(...msg.messages);
		},
		flush() {
			if (!hasPending) return;
			const messages = pendingMessages;
			const transcriptViewId = pendingTranscriptViewId;
			const chatId = pendingChatId;
			const firstOrdinal = pendingFirstOrdinal;
			const lastOrdinal = pendingLastOrdinal;
			const resendCandidates = pendingResendCandidates;
			pendingMessages = [];
			pendingTranscriptViewId = '';
			pendingChatId = '';
			pendingFirstOrdinal = 0;
			pendingLastOrdinal = 0;
			pendingResendCandidates = [];
			hasPending = false;
			const result = panels.applyCommittedBatch({
				chatId, transcriptViewId, messages, firstOrdinal, lastOrdinal, resendCandidates,
				noticeRevision: panels.noticeRevisionFor(chatId),
			});
			if (result.kind !== 'applied' || result.localRecoverySurfaceIds.length) reload(panels, chatId);
		},
	};
}

export function createEventRouter(events: ConversationEvents, stores: ChatSyncPorts): void {
	const { sessions, panels, conversationUi } = stores;
	const messages = createChatMessagesAccumulator(panels);
	let pending = $state(false);

	function flush() {
		pending = false;
		messages.flush();
	}

	const transientTranscriptViews = new Map<string, string>();

	const refreshTransientFeed = (chatId: string, requestedTranscriptViewId: string) => {
		const previousTranscriptViewId =
			conversationUi.getTransientFeed(chatId)?.transcriptViewId;
		const knownTranscriptViewId = transientTranscriptViews.get(chatId);
		if (knownTranscriptViewId && knownTranscriptViewId !== requestedTranscriptViewId
			&& previousTranscriptViewId !== requestedTranscriptViewId) return;
		transientTranscriptViews.set(chatId, requestedTranscriptViewId);
		const response = conversationUi.captureExecutionResponse();
		void getChatSnapshot(chatId, 1)
			.then((snapshot) => {
				const currentView = transientTranscriptViews.get(chatId);
				if (currentView !== requestedTranscriptViewId && currentView !== snapshot.transientFeed.transcriptViewId) return;
				const result = response.setTransientFeedFromSnapshot(snapshot.transientFeed);
				if (result.kind !== 'applied') return;
				const snapshotTranscriptViewId = snapshot.transientFeed.transcriptViewId;
				transientTranscriptViews.set(chatId, snapshotTranscriptViewId);
				if (
					(previousTranscriptViewId && previousTranscriptViewId !== snapshotTranscriptViewId) ||
					requestedTranscriptViewId !== snapshotTranscriptViewId
				)
					handleViewTransition(chatId, snapshotTranscriptViewId);
			})
			.catch(() => undefined);
	};

	function handleViewTransition(chatId: string, transcriptViewId: string) {
		flush();
		if (panels.transcriptCache.readAppliedCursor(chatId)?.transcriptViewId === transcriptViewId) return;
		const rendered = panels.panelsForChat(chatId).length > 0;
		stores.chatState.discardChat(chatId);
		panels.handleViewReplacement(chatId);
		if (rendered) void panels.loadChatSnapshot(chatId).catch(() => undefined);
		else if (sessions.selectedChat?.id === chatId) reload(panels, chatId);
	}

	function onMessages(msg: ChatMessagesMessage) {
		const chatId = msg.chatId;
		const batch = { chatId, messages: msg.messages.map(entry => entry.message) };
		const timestamp = applyChatMessageBatchActivity(sessions, chatId, batch.messages);
		if (chatId === sessions.selectedChat?.id && timestamp && document.visibilityState === 'visible') {
			stores.readReceiptOutbox.enqueue(chatId, timestamp);
			sessions.patchLastReadAt(chatId, timestamp);
		}
		pending = true;
		messages.enqueue(msg);
		handlePlanModeMessages(batch, stores);
		handlePermissionLifecycleFromBatch(batch, stores);
	}

	function receive(msg: ConversationEvent): void {
		switch (msg.type) {
			case 'chat-messages': return onMessages(msg);
			case 'chat-transcript-replaced':
				void sessions.quietRefreshChats();
				transientTranscriptViews.set(msg.chatId, msg.transcriptViewId);
				conversationUi.removeTransientFeed(msg.chatId);
				return handleViewTransition(msg.chatId, msg.transcriptViewId);
			case 'chat-transient-feed-mutation': {
				const result = conversationUi.applyTransientFeedMutation(msg);
				if (result.kind === 'snapshot-required' || result.kind === 'corrupt') {
					refreshTransientFeed(msg.chatId, msg.transcriptViewId);
				}
				return;
			}
			case 'agent-run-finished': return handleAgentComplete(msg, stores);
			case 'agent-run-failed': return handleAgentError(msg, stores);
			case 'chat-session-created': return handleChatCreated(msg, stores);
			case 'chat-session-stopped': return handleChatAborted(msg, stores);
			case 'chat-execution-control-updated': return handleExecutionControlUpdated(msg, stores);
			case 'chat-operational-notice':
				return panels.appendServerNotice(msg.chatId, msg.noticeType, operationalNoticeContent(msg));
			case 'ws-fault':
				flush();
				return handleWsError(msg, stores);
			case 'chat-title-updated': return handleChatTitle(msg, stores);
			case 'chat-activity-updated':
				sessions.patchChat(msg.chatId, { activityStatus: msg.activityStatus, activeOrderAt: msg.activeOrderAt });
				return;
			case 'chat-project-path-updated': return handleChatProjectPathUpdated(msg, stores);
			case 'chat-session-deleted':
				transientTranscriptViews.delete(msg.chatId);
				conversationUi.removeTransientFeed(msg.chatId);
				return handleChatDeleted(msg, stores);
			case 'chat-read-updated-v1': return handleChatReadUpdated(msg, stores);
			case 'chat-list-refresh-requested': return handleChatListInvalidated(msg, stores);
		}
	}

	$effect(() => untrack(() => events.mount({ receive, flush })));
	$effect(() => {
		if (pending) untrack(flush);
	});
}
