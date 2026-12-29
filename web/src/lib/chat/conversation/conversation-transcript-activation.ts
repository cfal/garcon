import { getChatSnapshot } from '$lib/api/chats.js';
import {
	INITIAL_VISIBLE_MESSAGES,
	type ChatSnapshotLoadOptions,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type {
	PanelTranscriptSnapshotLoader,
	SessionControllerDeps,
	SessionTranscriptLoadTarget,
} from './conversation-session-controller-types.js';

type TranscriptActivationDeps = Pick<
	SessionControllerDeps,
	'sessions' | 'chatState' | 'conversationUi' | 'readReceiptOutbox' | 'scrollToBottom'
>;

export interface TranscriptActivationOptions {
	minimumMessageLimit?: number;
	restoreBottom?: boolean;
	force?: boolean;
}

export async function loadChatTranscript(
	deps: TranscriptActivationDeps,
	chatId: string,
	options: TranscriptActivationOptions = {},
	transcript: SessionTranscriptLoadTarget = deps.chatState,
	loadPanelSnapshot?: PanelTranscriptSnapshotLoader,
): Promise<void> {
	let minimumMessageLimit =
		options.minimumMessageLimit ??
		Math.min(transcript.chatMessages.length, INITIAL_VISIBLE_MESSAGES);

	if (transcript.chatMessages.length === 0) {
		const restored = transcript.activateChat(chatId);
		minimumMessageLimit = Math.max(minimumMessageLimit, restored?.count ?? 0);
	}

	if (options.restoreBottom !== false && transcript.chatMessages.length > 0) {
		requestBottomRestore(deps, chatId);
	}

	const executionResponse = deps.conversationUi.captureExecutionResponse();
	const initialSnapshotPromise = getChatSnapshot(chatId, 1).catch(() => null);
	const loadOptions: ChatSnapshotLoadOptions = {
		minimumLimit: minimumMessageLimit,
		purpose: 'activation',
		...(options.force ? { force: true } : {}),
	};
	if (loadPanelSnapshot) {
		const loaded = await loadPanelSnapshot(loadOptions);
		if (!loaded) return;
	} else {
		await transcript.loadMessages(chatId, loadOptions);
	}
	if (deps.sessions.selectedChatId !== chatId) return;

	if (options.restoreBottom !== false) requestBottomRestore(deps, chatId);

	const record = deps.sessions.byId[chatId];
	if (record?.lastActivityAt && (!record.lastReadAt || record.lastReadAt < record.lastActivityAt)) {
		deps.readReceiptOutbox.enqueue(chatId, record.lastActivityAt);
		deps.sessions.patchLastReadAt(chatId, record.lastActivityAt);
	}

	const initialSnapshot = await initialSnapshotPromise;
	const loadedCursor = transcript.transcriptCache.readAppliedCursor(chatId);
	if (
		deps.sessions.selectedChatId === chatId &&
		initialSnapshot?.chat.id === chatId &&
		initialSnapshot.transcript.availability === 'available' &&
		!loadedCursor?.stale &&
		initialSnapshot.transcript.transcriptViewId === loadedCursor?.transcriptViewId
	) {
		executionResponse.setTransientFeedFromSnapshot(initialSnapshot.transientFeed);
	}
}

function requestBottomRestore(
	deps: Pick<SessionControllerDeps, 'sessions' | 'chatState' | 'scrollToBottom'>,
	chatId: string,
): void {
	requestAnimationFrame(() => {
		if (deps.sessions.selectedChatId !== chatId || deps.chatState.isUserScrolledUp) {
			return;
		}
		deps.scrollToBottom();
	});
}
