import {
	type ChatHistoryState,
	type TranscriptMessage,
	type TranscriptPage,
} from '$shared/chat-view';
import {
	TRANSCRIPT_ANCHOR_TARGET,
	transcriptAnchorContinuation,
	type TranscriptAnchorRequest,
	type TranscriptAnchorPage,
} from '$shared/transcript-anchor-page';
import { countTranscriptAnchors, loadTranscriptPageDemand, planTranscriptPage, type TranscriptAnchorSnapshot } from './transcript-page-demand.js';
import {
	consumeTranscriptRawFetch,
	idlePageState,
	type TranscriptPageApplicationGate,
	type TranscriptPageDirection,
	type TranscriptPageLoadResult,
	type TranscriptPageState,
	type TranscriptRawFetchBudget,
} from './transcript-page-progress.js';

interface TranscriptPageHost {
	readonly combineMessages: boolean;
	activeChatId: string | null;
	transcriptViewId: string;
	entries: TranscriptMessage[];
	lastOrdinal: number;
	nextBeforeOrdinal: number | null;
	loadedThroughOrdinal: number;
	hasEarlierMessages: boolean;
	hasLaterMessages: boolean;
	visibleMessageCount: number;
	readonly displayMessageCount: number;
	pageStates: Record<TranscriptPageDirection, TranscriptPageState>;
	loadMessages(chatId: string): Promise<unknown>;
	recoverTranscriptCursorAhead(chatId: string, transcriptViewId: string): Promise<void>;
}

interface TranscriptPageLoaderOptions {
	onDemandSeeded(): void;
	onHistoryUnavailable(
		chatId: string,
		historyState: Exclude<ChatHistoryState, { kind: 'complete' }>,
	): void;
	onPageApplied(direction: TranscriptPageDirection, messages: readonly TranscriptMessage[]): void;
	onEarlierPageProgress(chatId: string, requestBeforeOrdinal: number, page: TranscriptPage): void;
}

export interface TranscriptPageLoadOptions {
	applicationGate?: TranscriptPageApplicationGate;
	shouldContinue?: () => Promise<boolean>;
	preempt?: boolean;
	rawFetchBudget?: TranscriptRawFetchBudget;
	targetOrdinal?: number;
}

export class TranscriptPageLoader {
	#loadPromise: Promise<TranscriptPageLoadResult> | null = null;
	#loadingChatId: string | null = null;
	#loadingDirection: TranscriptPageDirection | null = null;
	#operationEpoch = 0;
	#pending: Record<TranscriptPageDirection, TranscriptAnchorRequest | null> = {
		earlier: null,
		later: null,
	};

	constructor(
		private readonly host: TranscriptPageHost,
		private readonly options: TranscriptPageLoaderOptions,
	) {}

	hasPending(direction: TranscriptPageDirection): boolean {
		return this.#pending[direction] !== null;
	}

	isLoading(direction: TranscriptPageDirection): boolean {
		return this.#loadingDirection === direction && this.#loadPromise !== null;
	}

	seed(direction: TranscriptPageDirection, request: TranscriptAnchorRequest | null): void {
		this.#pending[direction] = request;
		this.options.onDemandSeeded();
	}

	seedRestoredAnchorTarget(chatId: string): void {
		if (!this.host.combineMessages) return;
		this.#seedEarlierRemainder(chatId, TRANSCRIPT_ANCHOR_TARGET - countTranscriptAnchors(this.host.entries));
	}

	#seedEarlierRemainder(chatId: string, anchorsRemaining: number): void {
		this.seed('earlier', anchorsRemaining > 0 && this.host.nextBeforeOrdinal !== null ? {
			chatId, transcriptViewId: this.host.transcriptViewId, direction: 'backward',
			cursorOrdinal: this.host.nextBeforeOrdinal, anchorsRemaining,
		} : null);
	}

	seedAnchorSnapshot(chatId: string, snapshot: TranscriptAnchorSnapshot): void {
		const chunk = snapshot.finalChunk;
		if (chunk.direction === 'forward') {
			this.seed('later', chunk.endOrdinal - 1 === this.host.loadedThroughOrdinal
				? transcriptAnchorContinuation(chunk) : null);
		} else if (this.host.nextBeforeOrdinal === chunk.startOrdinal) {
			this.seed('earlier', transcriptAnchorContinuation(chunk));
		} else {
			this.#seedEarlierRemainder(chatId, chunk.anchorsRemaining - countTranscriptAnchors(this.host.entries, chunk.startOrdinal));
		}
	}

	load(
		direction: TranscriptPageDirection,
		chatId: string,
		options: TranscriptPageLoadOptions = {},
	): Promise<TranscriptPageLoadResult> {
		if (this.#loadPromise) {
			if (this.#loadingDirection === direction && this.#loadingChatId === chatId) {
				return this.#loadPromise;
			}
			if (!options.preempt) return Promise.resolve('invalidated');
			this.suspend();
		}
		if (!chatId || !this.#canLoad(direction)) return Promise.resolve('exhausted');

		const retryError =
			this.host.pageStates[direction].status === 'error'
				? this.host.pageStates[direction].error
				: null;
		this.host.pageStates[direction] = { status: 'loading', error: retryError };
		const loadPromise = this.#performLoad(direction, chatId, options);
		this.#loadPromise = loadPromise;
		this.#loadingChatId = chatId;
		this.#loadingDirection = direction;
		return loadPromise.finally(() => this.#finish(loadPromise, direction));
	}

	suspend(): void {
		this.#operationEpoch += 1;
		this.#loadPromise = null;
		this.#loadingChatId = null;
		this.#loadingDirection = null;
		for (const direction of ['earlier', 'later'] as const) {
			const pageState = this.host.pageStates[direction];
			if (pageState.status === 'loading') {
				this.host.pageStates[direction] = pageState.error
					? { status: 'error', error: pageState.error }
					: idlePageState();
			}
		}
	}

	invalidate(): void {
		this.suspend();
		this.#pending = { earlier: null, later: null };
		this.host.pageStates = { earlier: idlePageState(), later: idlePageState() };
	}

	#canLoad(direction: TranscriptPageDirection): boolean {
		if (this.hasPending(direction)) return true;
		return direction === 'earlier' ? this.host.hasEarlierMessages : this.host.hasLaterMessages;
	}

	async #performLoad(
		direction: TranscriptPageDirection,
		chatId: string,
		options: TranscriptPageLoadOptions,
	): Promise<TranscriptPageLoadResult> {
		const { transcriptViewId, lastOrdinal } = this.host;
		const operationEpoch = this.#operationEpoch;
		const earlier = direction === 'earlier';
		const boundary = () => earlier ? this.host.nextBeforeOrdinal : this.host.loadedThroughOrdinal;
		const isCurrent = () => this.#operationEpoch === operationEpoch
			&& this.host.activeChatId === chatId
			&& this.host.transcriptViewId === transcriptViewId;
		const canApply = async () => isCurrent()
			&& (!options.applicationGate || (await options.applicationGate()) === 'apply')
			&& isCurrent();
		const throughOrdinal = earlier ? undefined : lastOrdinal;
		let progressed = false;
		try {
			do {
				const cursorOrdinal = boundary();
				if (cursorOrdinal === null || !consumeTranscriptRawFetch(options.rawFetchBudget)) {
					return progressed ? 'loaded' : 'exhausted';
				}
				const pending = this.#pending[direction];
				const request = pending?.transcriptViewId === transcriptViewId && pending.cursorOrdinal === cursorOrdinal
					? pending : planTranscriptPage(this.host.combineMessages, {
						chatId, transcriptViewId, cursorOrdinal, throughOrdinal, direction: earlier ? 'backward' : 'forward',
					});
				const anchored = 'anchorsRemaining' in request;
				if (anchored) {
					this.#pending[direction] = request;
					if (options.shouldContinue && !(await options.shouldContinue())) return 'invalidated';
					if (!isCurrent() || boundary() !== cursorOrdinal) return 'invalidated';
				}
				const result = await loadTranscriptPageDemand({
					request, isCurrent, throughOrdinal, knownHeads: [{ transcriptViewId, lastOrdinal }],
					rawFetchBudget: options.rawFetchBudget,
					targetOrdinal: options.targetOrdinal,
					onPageValidated: earlier
						? (before, page) => this.options.onEarlierPageProgress(chatId, before, page)
						: undefined,
				});
				if (result.kind === 'invalidated' || !isCurrent()) return 'invalidated';
				if (!anchored && !(await canApply())) return 'invalidated';
				if (result.kind === 'cursor-ahead' || result.kind === 'view-changed') {
					if (!anchored) await this.host.loadMessages(chatId);
					else await this.host.recoverTranscriptCursorAhead(chatId, transcriptViewId);
					return 'invalidated';
				}
				if (result.kind === 'unavailable') {
					this.options.onHistoryUnavailable(chatId, result.response.historyState);
					return 'invalidated';
				}
				const { page, finalChunk } = result;
				if (anchored && (!(await canApply()) || boundary() !== cursorOrdinal)) return 'invalidated';
				const status = this.#publishPage(direction, cursorOrdinal, page, finalChunk, options.targetOrdinal);
				if (status) return status;
				progressed = true;
			} while (isCurrent());
			return 'invalidated';
		} catch (error) {
			if (!isCurrent()) return 'invalidated';
			if (this.host.combineMessages || await canApply()) {
				this.host.pageStates[direction] = {
					status: 'error',
					error: error instanceof Error ? error.message : 'Page load failed',
				};
			}
			console.error(`Error loading ${direction} messages:`, error);
			return 'failed';
		}
	}

	#publishPage(
		direction: TranscriptPageDirection,
		cursorOrdinal: number,
		page: TranscriptPage,
		chunk: TranscriptAnchorPage | undefined,
		targetOrdinal: number | undefined,
	): TranscriptPageLoadResult | null {
		const earlier = direction === 'earlier';
		const advanced = chunk ? chunk.startOrdinal < chunk.endOrdinal : page.messages.length > 0;
		this.#applyPage(direction, page, advanced, !chunk);
		if (chunk && earlier && advanced) {
			this.options.onEarlierPageProgress(chunk.chatId, cursorOrdinal, page);
		}
		this.#pending[direction] = chunk ? transcriptAnchorContinuation(chunk) : null;
		if (advanced) this.options.onPageApplied(direction, page.messages);
		if (!chunk) return advanced || !earlier ? 'loaded' : 'exhausted';
		if (earlier && targetOrdinal !== undefined && chunk.startOrdinal <= targetOrdinal
			&& targetOrdinal < chunk.endOrdinal) return 'loaded';
		if (this.#pending[direction]) return null;
		return advanced || chunk.pageStatus === 'complete' ? 'loaded' : 'exhausted';
	}

	#applyPage(
		direction: TranscriptPageDirection,
		page: TranscriptPage,
		advanced: boolean,
		raw: boolean,
	): void {
		const earlier = direction === 'earlier';
		if (earlier) {
			this.host.nextBeforeOrdinal = page.nextBeforeOrdinal;
			this.host.hasEarlierMessages = page.nextBeforeOrdinal !== null;
		} else {
			this.host.loadedThroughOrdinal = page.pageNewestOrdinal;
		}
		if (!earlier || raw) {
			this.host.lastOrdinal = Math.max(this.host.lastOrdinal, page.lastOrdinal);
			this.host.hasLaterMessages = this.host.loadedThroughOrdinal < this.host.lastOrdinal;
		}
		if (!advanced) return;
		this.host.entries = earlier ? [...page.messages, ...this.host.entries] : [...this.host.entries, ...page.messages];
		if (!raw) return;
		this.host.visibleMessageCount += page.messages.length;
		if (!earlier && !this.host.hasLaterMessages) {
			this.host.visibleMessageCount = Math.min(this.host.visibleMessageCount, this.host.displayMessageCount);
		}
	}

	#finish(
		loadPromise: Promise<TranscriptPageLoadResult>,
		direction: TranscriptPageDirection,
	): void {
		if (this.#loadPromise !== loadPromise) return;
		this.#loadPromise = null;
		this.#loadingChatId = null;
		this.#loadingDirection = null;
		if (this.host.pageStates[direction].status === 'loading') {
			this.host.pageStates[direction] = idlePageState();
		}
	}
}
