import type {
	ChatTranscriptCache,
	ChatTranscriptSnapshot,
} from './chat-transcript-cache.svelte.js';
import type { ChatMessage } from '$shared/chat-types';
import type { ChatHistoryState, ResendCandidate, TranscriptMessage, TranscriptPage } from '$shared/chat-view';
import type { ActiveTranscriptState, ActiveTranscriptStateOptions, MessageApplyResult } from './active-transcript-state.svelte.js';
import type { ChatLoadMessagesOptions } from './active-transcript-port.js';
import type { ConversationFeedMutationKind } from './conversation-feed-mutations.js';
import { loadTranscriptPageDemand, planTranscriptPage } from './transcript-page-demand.js';
import { mergeTranscriptEntriesByOrdinal, retainTranscriptEntries, retainedEarlierPageCursor } from './transcript-page-progress.js';
import { responseMessageTypesAfter } from './transcript-row-projection.js';
import { transcriptSnapshotInstallMode, type TranscriptSnapshotInstallMode, type TranscriptWindowPage } from './transcript-window-loader.js';
import { formatRequestErrorMessage } from '$lib/api/request-error-message.js';
import { ApiError, isTransientRequestFailure } from '$lib/api/client.js';

type TranscriptSnapshotHost = Pick<ActiveTranscriptState,
	| 'abortSnapshotLoad'
	| 'activeChatId'
	| 'beginSnapshotLoad'
	| 'chatMessages'
	| 'combineMessages'
	| 'entries'
	| 'failSnapshotLoad'
	| 'hasEarlierMessages'
	| 'hasLaterMessages'
	| 'lastOrdinal'
	| 'loadedThroughOrdinal'
	| 'nextBeforeOrdinal'
	| 'recoverTranscriptCursorAhead'
	| 'setFromPage'
	| 'transcriptCache'
	| 'transcriptViewId'
	| 'windowRevision'
>;

interface TranscriptSnapshotLoaderOptions {
	isCurrentLoad(epoch: number): boolean;
	onHistoryUnavailable(chatId: string, history: Exclude<ChatHistoryState, { kind: 'complete' }>): void;
	onSnapshotResendCandidates?: ActiveTranscriptStateOptions['onSnapshotResendCandidates'];
	growVisibleWindow(): void;
	resetVisibleWindow(): void;
	onApplied(kind: ConversationFeedMutationKind, responseMessageTypes?: readonly string[]): void;
}

interface SnapshotAttemptContext {
	epoch: number;
	snapshotRead: ReturnType<ChatTranscriptCache['trackSnapshotRead']>;
	cachedCursorAtStart: ReturnType<ChatTranscriptCache['readAppliedCursor']>;
	cachedViewAtStart?: string;
}

type SnapshotAttemptResult =
	| { kind: 'retry' }
	| { kind: 'complete'; messages: ChatMessage[] };

function isReplayClearableSnapshotError(error: unknown): boolean {
	return isTransientRequestFailure(error)
		|| (error instanceof ApiError && error.retryable && error.status >= 500);
}

export class TranscriptSnapshotLoader {
	constructor(
		private readonly host: TranscriptSnapshotHost,
		private readonly options: TranscriptSnapshotLoaderOptions,
	) {}

	installCachedSnapshot(chatId: string, context?: SnapshotAttemptContext): MessageApplyResult | 'stale' {
		const snapshot = this.restoreCache(chatId);
		if (!snapshot || snapshot.stale) return 'stale';
		const epoch = this.host.beginSnapshotLoad(chatId);
		if (context) context.epoch = epoch;
		const result = this.host.setFromPage(
			chatId,
			{
				transcriptViewId: snapshot.transcriptViewId,
				messages: snapshot.messages,
				lastOrdinal: snapshot.lastOrdinal,
				pageOldestOrdinal: snapshot.oldestOrdinal,
				pageNewestOrdinal: snapshot.lastOrdinal,
				nextBeforeOrdinal: snapshot.nextBeforeOrdinal,
				hasMore: snapshot.nextBeforeOrdinal !== null,
			},
			epoch,
		);
		if (result === 'view-changed' || result === 'gap-detected') {
			this.host.abortSnapshotLoad(epoch);
		}
		return result;
	}

	restoreCache(chatId: string): ChatTranscriptSnapshot | null {
		const snapshot = this.host.transcriptCache.get(chatId);
		if (!snapshot) return this.host.transcriptCache.hydrate(chatId);
		this.host.transcriptCache.markAccessed(chatId);
		return snapshot;
	}

	installWindow(chatId: string, page: TranscriptWindowPage, mode: TranscriptSnapshotInstallMode): void {
		if (mode === 'merge') this.#mergeSnapshot(chatId, page);
		else if (mode === 'preserve-window') this.#preserveWindowFromSnapshot(chatId, page);
		else this.#replaceFromSnapshot(chatId, page);
	}

	retainWindow(messages: TranscriptMessage[], edge: 'earlier' | 'later', nextBeforeOrdinal: number | null) {
		if (this.host.combineMessages) return { retainedMessages: messages, nextBeforeOrdinal };
		const retainedMessages = retainTranscriptEntries(messages, edge);
		return {
			retainedMessages,
			nextBeforeOrdinal: retainedEarlierPageCursor(messages, retainedMessages, nextBeforeOrdinal),
		};
	}

	publishResendCandidates(
		chatId: string,
		candidates: readonly ResendCandidate[],
		frontier: { transcriptViewId: string; lastOrdinal: number },
	): void {
		this.options.onSnapshotResendCandidates?.(chatId, candidates, {
			transcriptViewId: frontier.transcriptViewId,
			lastOrdinal: frontier.lastOrdinal,
		});
	}

	#mergeSnapshot(chatId: string, page: TranscriptWindowPage): void {
		const previousEntries = this.host.entries;
		const previousLastOrdinal = this.host.lastOrdinal;
		const previousLoadedThroughOrdinal = this.host.loadedThroughOrdinal;
		const mergedEntries = mergeTranscriptEntriesByOrdinal(previousEntries, page.messages);
		const mergedLastOrdinal = Math.max(previousLastOrdinal, page.lastOrdinal);
		const mergedLoadedThroughOrdinal = Math.max(
			previousLoadedThroughOrdinal,
			page.pageNewestOrdinal,
		);
		const pageExtendsEarlier = this.host.nextBeforeOrdinal !== null
			&& (
				page.nextBeforeOrdinal === null
				|| page.nextBeforeOrdinal <= this.host.nextBeforeOrdinal
			);
		const nextBeforeOrdinal = pageExtendsEarlier
			? page.nextBeforeOrdinal
			: this.host.nextBeforeOrdinal;
		this.#publishSnapshotCache(chatId, {
			...page,
			messages: mergedEntries,
			lastOrdinal: mergedLastOrdinal,
			pageOldestOrdinal: mergedEntries[0]?.ordinal ?? 0,
			pageNewestOrdinal: mergedLoadedThroughOrdinal,
			nextBeforeOrdinal,
			hasMore: nextBeforeOrdinal !== null,
		});
		this.host.entries = mergedEntries;
		this.host.lastOrdinal = mergedLastOrdinal;
		this.host.loadedThroughOrdinal = mergedLoadedThroughOrdinal;
		this.host.nextBeforeOrdinal = nextBeforeOrdinal;
		this.host.hasEarlierMessages = nextBeforeOrdinal !== null;
		this.host.hasLaterMessages = mergedLoadedThroughOrdinal < mergedLastOrdinal;
		this.options.growVisibleWindow();

		const cursorAdvanced = mergedLastOrdinal > previousLastOrdinal;
		if (mergedEntries === previousEntries && !cursorAdvanced) return;
		const preservesExistingPrefix = previousEntries.every(
			(entry, index) => mergedEntries[index] === entry,
		);
		if (preservesExistingPrefix) {
			this.options.onApplied(
				'live-append',
				responseMessageTypesAfter(page.messages, previousLastOrdinal),
			);
		} else {
			this.options.onApplied('presentation-structure');
		}
	}

	#preserveWindowFromSnapshot(chatId: string, page: TranscriptWindowPage): void {
		const previouslyHadLaterMessages = this.host.hasLaterMessages;
		this.#publishSnapshotCache(chatId, page);
		this.host.lastOrdinal = Math.max(this.host.lastOrdinal, page.lastOrdinal);
		this.host.hasLaterMessages = this.host.loadedThroughOrdinal < this.host.lastOrdinal;
		this.options.growVisibleWindow();
		if (this.host.hasLaterMessages !== previouslyHadLaterMessages) {
			this.options.onApplied('presentation-structure');
		}
	}

	#replaceFromSnapshot(chatId: string, page: TranscriptWindowPage): void {
		const replacesTranscriptView = this.host.transcriptViewId !== ''
			&& page.transcriptViewId !== this.host.transcriptViewId;
		this.#publishSnapshotCache(chatId, page);
		this.host.windowRevision += 1;
		if (replacesTranscriptView) {
			this.options.resetVisibleWindow();
		}
		const { retainedMessages, nextBeforeOrdinal } = this.retainWindow(
			page.messages,
			'later',
			page.nextBeforeOrdinal,
		);
		this.host.transcriptViewId = page.transcriptViewId;
		this.host.entries = retainedMessages;
		this.host.lastOrdinal = page.lastOrdinal;
		this.host.loadedThroughOrdinal = page.pageNewestOrdinal;
		this.host.nextBeforeOrdinal = nextBeforeOrdinal;
		this.host.hasEarlierMessages = nextBeforeOrdinal !== null;
		this.host.hasLaterMessages = page.pageNewestOrdinal < page.lastOrdinal;
		this.options.onApplied('replacement');
	}

	async load(
		chatId: string,
		options: ChatLoadMessagesOptions = {},
	): Promise<ChatMessage[]> {
		if (!chatId) return [];
		const maxAttempts = 2;
		let lastAttempt: SnapshotAttemptContext | null = null;

		for (let attempt = 0; attempt < maxAttempts; attempt += 1) {
			const snapshotRead = this.host.transcriptCache.trackSnapshotRead(chatId);
			const cachedCursorAtStart = this.host.transcriptCache.readAppliedCursor(chatId);
			const cachedViewAtStart = cachedCursorAtStart?.transcriptViewId;
			const epoch = this.host.beginSnapshotLoad(chatId);
			const context: SnapshotAttemptContext = {
				epoch,
				snapshotRead,
				cachedCursorAtStart,
				cachedViewAtStart,
			};
			lastAttempt = context;
			try {
				const result = await this.#loadSnapshotAttempt(chatId, options, context);
				if (result.kind === 'complete') return result.messages;
				if (!this.#isCurrentSnapshotAttempt(chatId, options, context)) {
					this.host.abortSnapshotLoad(context.epoch);
					return this.host.chatMessages;
				}
			} finally {
				snapshotRead.release();
			}
		}

		const error = new Error('Chat generation changed while loading messages');
		if (lastAttempt && this.#isCurrentSnapshotAttempt(chatId, options, lastAttempt)) {
			this.host.failSnapshotLoad(chatId, lastAttempt.epoch, error.message, false);
		}
		throw error;
	}

	#isCurrentSnapshotAttempt(
		chatId: string,
		options: ChatLoadMessagesOptions,
		context: SnapshotAttemptContext,
	): boolean {
		return !options.signal?.aborted
			&& this.options.isCurrentLoad(context.epoch)
			&& context.snapshotRead.isCurrent()
			&& (!this.host.activeChatId || this.host.activeChatId === chatId);
	}

	async #loadSnapshotAttempt(
		chatId: string,
		options: ChatLoadMessagesOptions,
		context: SnapshotAttemptContext,
	): Promise<SnapshotAttemptResult> {
		const { cachedCursorAtStart, cachedViewAtStart } = context;
		const isCurrent = () => this.#isCurrentSnapshotAttempt(chatId, options, context);
		try {
			const knownHeads = [{ transcriptViewId: this.host.transcriptViewId, lastOrdinal: this.host.lastOrdinal }];
			if (cachedCursorAtStart) knownHeads.push(cachedCursorAtStart);
			const demand = await loadTranscriptPageDemand({
				request: planTranscriptPage(this.host.combineMessages, {
					chatId, direction: 'backward', purpose: options.purpose, minimumLimit: options.minimumLimit,
				}),
				knownHeads,
				isCurrent,
				signal: options.signal,
				isDisjoint: (page) => transcriptSnapshotInstallMode(this.host, chatId, page) === 'preserve-window',
			});
			if (options.signal?.aborted) throw options.signal.reason;
			if (demand.kind === 'invalidated' || !isCurrent()) {
				this.host.abortSnapshotLoad(context.epoch);
				return { kind: 'complete', messages: this.host.chatMessages };
			}
			const cachedView = this.host.transcriptCache.readAppliedCursor(chatId)?.transcriptViewId;
			const responseView = demand.kind === 'complete' ? demand.page.transcriptViewId : undefined;
			if (cachedView && cachedView !== cachedViewAtStart && cachedView !== responseView) {
				this.host.abortSnapshotLoad(context.epoch);
				if (this.installCachedSnapshot(chatId, context) === 'applied') {
					return { kind: 'complete', messages: this.host.chatMessages };
				}
				return { kind: 'retry' };
			}
			if (demand.kind === 'unavailable') {
				if (!isCurrent()) return { kind: 'complete', messages: this.host.chatMessages };
				this.options.onHistoryUnavailable(chatId, demand.response.historyState);
				return { kind: 'complete', messages: [] };
			}
			if (demand.kind === 'view-changed') {
				this.host.abortSnapshotLoad(context.epoch);
				return { kind: 'retry' };
			}
			if (demand.kind === 'cursor-ahead') {
				await this.host.recoverTranscriptCursorAhead(chatId, demand.transcriptViewId ?? this.host.transcriptViewId);
				if (options.signal?.aborted) throw options.signal.reason;
				this.host.abortSnapshotLoad(context.epoch);
				if (isCurrent()) return { kind: 'retry' };
				return { kind: 'complete', messages: this.host.chatMessages };
			}
			const result = this.host.setFromPage(chatId, demand.page, context.epoch, undefined, demand);
			if (result === 'applied' || result === 'stale') {
				return { kind: 'complete', messages: this.host.chatMessages };
			}
			this.host.abortSnapshotLoad(context.epoch);
			return { kind: 'retry' };
		} catch (error) {
			if (options.signal?.aborted || !isCurrent()) {
				this.host.abortSnapshotLoad(context.epoch);
				throw error;
			}
			this.host.failSnapshotLoad(
				chatId,
				context.epoch,
				formatRequestErrorMessage(error, 'Failed to load messages'),
				isReplayClearableSnapshotError(error),
			);
			throw error;
		}
	}

	#publishSnapshotCache(chatId: string, page: TranscriptPage): void {
		const current = this.host.transcriptCache.get(chatId);
		if (current && !current.stale && current.transcriptViewId === page.transcriptViewId) {
			if (current.lastOrdinal > page.pageNewestOrdinal) return;
			if (current.lastOrdinal === page.pageNewestOrdinal
				&& (current.nextBeforeOrdinal ?? 1) <= (page.nextBeforeOrdinal ?? 1)) return;
		}
		this.host.transcriptCache.replaceFromPage(chatId, page);
	}
}
