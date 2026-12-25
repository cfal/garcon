import type {
	ResendCandidate,
	TranscriptPage,
} from '$shared/chat-view';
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

export function transcriptSnapshotInstallMode(options: {
	activeChatId: string | null;
	chatId: string;
	transcriptViewId: string;
	entryCount: number;
	loadedThroughOrdinal: number;
	nextBeforeOrdinal: number | null;
	page: TranscriptPage;
}): TranscriptSnapshotInstallMode {
	if (
		options.activeChatId !== options.chatId
		|| options.transcriptViewId === ''
		|| options.transcriptViewId !== options.page.transcriptViewId
		|| options.entryCount === 0
	) {
		return 'replace';
	}
	const pageRawStartOrdinal = options.page.pageNewestOrdinal === 0
		? 0
		: options.page.nextBeforeOrdinal ?? 1;
	const currentRawStartOrdinal = options.loadedThroughOrdinal === 0
		? 0
		: options.nextBeforeOrdinal ?? 1;
	const intervalsTouch = options.page.pageNewestOrdinal === 0 || options.loadedThroughOrdinal === 0
		? options.page.pageNewestOrdinal === options.loadedThroughOrdinal
		: pageRawStartOrdinal <= options.loadedThroughOrdinal + 1
			&& currentRawStartOrdinal <= options.page.pageNewestOrdinal + 1;
	return intervalsTouch ? 'merge' : 'preserve-window';
}
