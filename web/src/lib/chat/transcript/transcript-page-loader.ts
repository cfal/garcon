import type { TranscriptPagingPolicy } from './transcript-paging-policy.js';
import {
	type ChatHistoryState,
	type TranscriptMessage,
	type TranscriptPage,
} from '$shared/chat-view';
import {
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
	readonly pagingPolicy: TranscriptPagingPolicy;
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
		this.#pending[direction] = this.host.pagingPolicy.anchorTarget !== null ? request : null;
		this.options.onDemandSeeded();
	}

	seedRestoredAnchorTarget(chatId: string): void {
		if (this.host.pagingPolicy.anchorTarget === null) return;
		this.#seedEarlierRemainder(chatId, this.host.pagingPolicy.anchorTarget - countTranscriptAnchors(this.host.entries));
	}

	#seedEarlierRemainder(chatId: string, anchorsRemaining: number): void {
		this.seed('earlier', anchorsRemaining > 0 && this.host.nextBeforeOrdinal !== null ? {
			chatId, transcriptViewId: this.host.transcriptViewId, direction: 'backward',
			cursorOrdinal: this.host.nextBeforeOrdinal, anchorsRemaining,
		} : null);
	}

	seedAnchorSnapshot(chatId: string, snapshot: TranscriptAnchorSnapshot, olderAnchors = 0): void {
		const chunk = snapshot.finalChunk;
		if (chunk.direction === 'forward') {
			this.seed('later', chunk.endOrdinal - 1 === this.host.loadedThroughOrdinal
				? transcriptAnchorContinuation(chunk) : null);
		} else if (this.host.nextBeforeOrdinal === chunk.startOrdinal) {
			this.seed('earlier', transcriptAnchorContinuation(chunk));
		} else {
			this.#seedEarlierRemainder(chatId, chunk.anchorsRemaining - olderAnchors);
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

		const transcriptViewId = this.host.transcriptViewId;
		const operationEpoch = this.#operationEpoch;
		const lastOrdinal = this.host.lastOrdinal;
		const retryError =
			this.host.pageStates[direction].status === 'error'
				? this.host.pageStates[direction].error
				: null;
		this.host.pageStates[direction] = { status: 'loading', error: retryError };
		const loadPromise = this.#performLoad(
			direction,
			chatId,
			transcriptViewId,
			operationEpoch,
			lastOrdinal,
			options,
		);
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
		if (this.host.pagingPolicy.anchorTarget !== null && this.hasPending(direction)) return true;
		return direction === 'earlier' ? this.host.hasEarlierMessages : this.host.hasLaterMessages;
	}

	async #performLoad(
		direction: TranscriptPageDirection,
		chatId: string,
		transcriptViewId: string,
		operationEpoch: number,
		lastOrdinal: number,
		options: TranscriptPageLoadOptions,
	): Promise<TranscriptPageLoadResult> {
		const policy = this.host.pagingPolicy;
		const earlier = direction === 'earlier';
		const boundary = () => earlier ? this.host.nextBeforeOrdinal : this.host.loadedThroughOrdinal;
		const isCurrent = () => this.#isCurrent(chatId, transcriptViewId, operationEpoch);
		const canApply = () => this.#canApply(chatId, transcriptViewId, operationEpoch, options.applicationGate);
		const throughOrdinal = earlier ? undefined : lastOrdinal;
		let progressed = false;
		try {
			do {
				const cursorOrdinal = boundary();
				if (cursorOrdinal === null || !consumeTranscriptRawFetch(options.rawFetchBudget)) {
					return progressed ? 'loaded' : 'exhausted';
				}
				const pending = policy.anchorTarget === null ? null : this.#pending[direction];
				const request = pending?.transcriptViewId === transcriptViewId && pending.cursorOrdinal === cursorOrdinal
					? pending : planTranscriptPage(policy, {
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
				const status = this.#publishPage(direction, cursorOrdinal, page, finalChunk, options.targetOrdinal, policy);
				if (status) return status;
				progressed = true;
			} while (isCurrent());
			return 'invalidated';
		} catch (error) {
			if (!isCurrent()) return 'invalidated';
			const canPublish = policy.anchorTarget === null ? await canApply() : isCurrent();
			if (canPublish) {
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
		policy: TranscriptPagingPolicy,
	): TranscriptPageLoadResult | null {
		const earlier = direction === 'earlier';
		const advanced = chunk ? chunk.startOrdinal < chunk.endOrdinal : page.messages.length > 0;
		this.#applyPage(direction, page, advanced, policy);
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
		policy: TranscriptPagingPolicy,
	): void {
		const earlier = direction === 'earlier';
		const raw = policy.anchorTarget === null;
		if (earlier) {
			this.host.nextBeforeOrdinal = page.nextBeforeOrdinal;
			this.host.hasEarlierMessages = page.nextBeforeOrdinal !== null;
		} else {
			this.host.loadedThroughOrdinal = page.pageNewestOrdinal;
		}
		if (!earlier || raw) {
			this.host.lastOrdinal = Math.max(this.host.lastOrdinal, page.lastOrdinal);
			const head = !earlier && raw ? page.lastOrdinal : this.host.lastOrdinal;
			this.host.hasLaterMessages = this.host.loadedThroughOrdinal < head;
		}
		if (!advanced) return;
		this.host.entries = earlier ? [...page.messages, ...this.host.entries] : [...this.host.entries, ...page.messages];
		if (!policy.windowVisibleRows) return;
		this.host.visibleMessageCount += page.messages.length;
		if (!earlier && !this.host.hasLaterMessages) {
			this.host.visibleMessageCount = Math.min(this.host.visibleMessageCount, this.host.displayMessageCount);
		}
	}

	#isCurrent(chatId: string, transcriptViewId: string, operationEpoch: number): boolean {
		return (
			this.#operationEpoch === operationEpoch &&
			this.host.activeChatId === chatId &&
			this.host.transcriptViewId === transcriptViewId
		);
	}

	async #canApply(
		chatId: string,
		transcriptViewId: string,
		operationEpoch: number,
		applicationGate: TranscriptPageApplicationGate | undefined,
	): Promise<boolean> {
		if (!this.#isCurrent(chatId, transcriptViewId, operationEpoch)) return false;
		if (applicationGate && (await applicationGate()) !== 'apply') return false;
		return this.#isCurrent(chatId, transcriptViewId, operationEpoch);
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
