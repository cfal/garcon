import { CARRYOVER_NOT_IMPORTED, type ChatHistoryState } from '$shared/chat-view';
import * as m from '$lib/paraglide/messages.js';
import type { LocalNoticeRow } from './local-notice.js';

type DegradedHistoryState = Extract<ChatHistoryState, { kind: 'degraded' }>;

function degradedHistoryContent(historyState: DegradedHistoryState): string {
	return historyState.errorCode === CARRYOVER_NOT_IMPORTED
		? m.chat_history_not_imported()
		: m.chat_history_unavailable();
}

export function displayLocalNotices(
	hasLaterMessages: boolean,
	historyState: ChatHistoryState,
	localNotices: readonly LocalNoticeRow[],
): readonly LocalNoticeRow[] {
	if (hasLaterMessages) return [];
	if (historyState.kind !== 'degraded') return localNotices;
	return [{
		kind: 'local-notice',
		id: 'history-unavailable',
		noticeType: 'error',
		content: degradedHistoryContent(historyState),
		timestamp: '',
	}, ...localNotices];
}
