import type {
	ResendCandidate,
	TranscriptPage,
} from '$shared/chat-view';
import type { ActiveTranscriptState } from './active-transcript-state.svelte.js';
import type { ChatTranscriptSnapshot } from './chat-transcript-cache.svelte.js';

export function mergeCachedLatestAnchorWindow(
	page: TranscriptWindowPage,
	cached: ChatTranscriptSnapshot | null,
): TranscriptWindowPage {
	if (!cached || cached.stale || cached.transcriptViewId !== page.transcriptViewId
		|| cached.lastOrdinal <= page.pageNewestOrdinal
		|| (cached.nextBeforeOrdinal ?? 1) > page.pageNewestOrdinal + 1) return page;
	return {
		...page,
		messages: [...page.messages, ...cached.messages.filter(entry => entry.ordinal > page.pageNewestOrdinal)],
		lastOrdinal: Math.max(page.lastOrdinal, cached.lastOrdinal),
		pageNewestOrdinal: cached.lastOrdinal,
	};
}

export type TranscriptWindowPage = TranscriptPage & {
	resendCandidates?: ResendCandidate[];
};

export type TranscriptSnapshotInstallMode = 'merge' | 'preserve-window' | 'replace';

export function preferCachedLatestTranscriptPage(
	page: TranscriptWindowPage,
	cached: ChatTranscriptSnapshot | null,
	resendCandidates: readonly ResendCandidate[],
): TranscriptWindowPage {
	if (
		!cached
		|| cached.stale
		|| cached.transcriptViewId !== page.transcriptViewId
		|| cached.lastOrdinal <= page.lastOrdinal
	) return page;

	return {
		...page,
		messages: cached.messages,
		lastOrdinal: cached.lastOrdinal,
		pageOldestOrdinal: cached.oldestOrdinal,
		pageNewestOrdinal: cached.lastOrdinal,
		nextBeforeOrdinal: cached.nextBeforeOrdinal,
		hasMore: cached.nextBeforeOrdinal !== null,
		resendCandidates: [...resendCandidates],
	};
}

export function transcriptSnapshotInstallMode(
	current: Pick<ActiveTranscriptState,
		'activeChatId' | 'transcriptViewId' | 'entries' | 'loadedThroughOrdinal' | 'nextBeforeOrdinal'>,
	chatId: string,
	page: TranscriptPage,
): TranscriptSnapshotInstallMode {
	if (
		current.activeChatId !== chatId
		|| current.transcriptViewId === ''
		|| current.transcriptViewId !== page.transcriptViewId
		|| current.entries.length === 0
	) {
		return 'replace';
	}
	const pageRawStartOrdinal = page.pageNewestOrdinal === 0
		? 0
		: page.nextBeforeOrdinal ?? 1;
	const currentRawStartOrdinal = current.loadedThroughOrdinal === 0
		? 0
		: current.nextBeforeOrdinal ?? 1;
	const intervalsTouch = page.pageNewestOrdinal === 0 || current.loadedThroughOrdinal === 0
		? page.pageNewestOrdinal === current.loadedThroughOrdinal
		: pageRawStartOrdinal <= current.loadedThroughOrdinal + 1
			&& currentRawStartOrdinal <= page.pageNewestOrdinal + 1;
	return intervalsTouch ? 'merge' : 'preserve-window';
}
