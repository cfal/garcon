import { TranscriptSnapshotLoader } from './transcript-snapshot-loader.js';
import {
	applyTranscriptAppend,
	type ChatHistoryState,
	type ResendCandidate,
	type TranscriptMessage,
	type TranscriptPage,
} from '$shared/chat-view';
import type { ChatMessage } from '$shared/chat-types';
import {
	loadScriptRequestPages,
	type ScriptRequestLoadStatus,
	type ScriptRequestPageCoordinator,
	type ScriptRequestTarget,
} from './script-request-pages.js';
import {
	loadTranscriptPageDemand,
	planTranscriptPage,
	type DemandedTranscriptWindow,
} from './transcript-page-demand.js';
import {
	ChatTranscriptCache,
	type ChatTranscriptApplyResult,
} from './chat-transcript-cache.svelte.ts';
import type {
	ConversationTranscriptOverlayMutation,
	ConversationTranscriptOverlayView,
} from './conversation-transcript-overlay-store.svelte.js';
import type {
	ChatCursor,
	ChatLoadMessagesOptions,
	ChatRestoreResult,
} from './active-transcript-port.js';
import {
	retainTranscriptEntries,
	type TranscriptPageApplicationGate,
	type TranscriptPageLoadResult,
	type TranscriptWindowLoadResult,
	type TranscriptWindowTarget,
} from './transcript-page-progress.js';
import { TranscriptPageLoader, type TranscriptPageLoadOptions } from './transcript-page-loader.js';
import {
	loadTranscriptRowPage,
	type TranscriptRowTarget,
	type TranscriptRowWindowResult,
} from './transcript-row-navigation.js';
import {
	mergeCachedLatestWindow,
	transcriptSnapshotInstallMode,
	type TranscriptWindowPage,
} from './transcript-window-loader.js';
import type { TranscriptAppendBatch, TranscriptReplayApplyResult } from './transcript-reconnect-replay.js';
import {
	responseMessageTypesAfter,
} from './transcript-row-projection.js';
import {
	ActiveTranscriptPresentationState,
	INITIAL_VISIBLE_MESSAGES,
	type ChatLoadStatus,
} from './active-transcript-presentation-state.svelte.js';
export type {
	ActiveTranscriptPort,
	ChatCursor,
	ChatLoadMessagesOptions,
	ChatRestoreResult,
	ChatSnapshotLoadOptions,
} from './active-transcript-port.js';
export type { ChatDisplayRow } from './transcript-row-projection.js';
export { INITIAL_VISIBLE_MESSAGES } from './active-transcript-presentation-state.svelte.js';
export type { ChatLoadStatus } from './active-transcript-presentation-state.svelte.js';

export type MessageApplyResult = TranscriptReplayApplyResult;
type PageApplyResult = MessageApplyResult | 'stale';

export interface ActiveTranscriptStateOptions {
	combineMessages?: boolean;
	onRecoveredMessages?: (chatId: string, messages: readonly TranscriptMessage[]) => void;
	recoverTranscript?: (chatId: string, transcriptViewId: string) => Promise<void>;
	onSnapshotResendCandidates?: (
		chatId: string,
		candidates: readonly ResendCandidate[],
		frontier: { transcriptViewId: string; lastOrdinal: number },
	) => void;
}

export interface SharedTranscriptCommit {
	readonly chatId: string;
	readonly transcriptViewId: string;
	readonly messages: TranscriptMessage[];
	readonly firstOrdinal: number;
	readonly lastOrdinal: number;
	readonly outcome: Extract<ChatTranscriptApplyResult, { status: 'applied' }>;
}

export interface TranscriptReplayErrorCapture {
	readonly transcriptViewId: string;
	readonly errorEpoch: number;
}

export class ActiveTranscriptState extends ActiveTranscriptPresentationState {
	readonly transcriptCache: ChatTranscriptCache;
	pagingRevision = $state(0);
	#commitBuffer: { owner: 'snapshot' | number; batches: TranscriptAppendBatch[] } | null = null;
	#settledSnapshotState: {
		loadStatus: ChatLoadStatus;
		loadError: string | null;
		errorEpoch: number;
		replayClearable: boolean;
	} | null = null;
	#snapshotChatId: string | null = null;
	#loadErrorReplayClearable = false;
	#errorEpoch = 0;
	#loadEpoch = 0;
	#windowNavigationEpoch = 0;
	#activeWindowNavigationEpoch: number | null = null;
	#windowSelectionRevision = 0;
	#pageLoader: TranscriptPageLoader;
	#snapshots: TranscriptSnapshotLoader;
	#scriptRequestCoordinator: ScriptRequestPageCoordinator | null = null;

	constructor(
		transcriptCache: ChatTranscriptCache,
		overlay: ConversationTranscriptOverlayView,
		private readonly options: ActiveTranscriptStateOptions = {},
	) {
		super(overlay, options.combineMessages);
		this.transcriptCache = transcriptCache;
		this.#pageLoader = new TranscriptPageLoader(this, {
			onDemandSeeded: () => { this.pagingRevision += 1; },
			onHistoryUnavailable: (chatId, historyState) => {
				this.#setUnavailableHistory(chatId, historyState);
			},
			onPageApplied: (direction, messages) => {
				if (this.activeChatId) this.options.onRecoveredMessages?.(this.activeChatId, messages);
				this.rememberExpandedVisibleWindow();
				this.feedMutations.record(
					direction === 'earlier' ? 'history-earlier' : 'history-later',
				);
			},
			onEarlierPageProgress: (chatId, requestBeforeOrdinal, page) => {
				this.transcriptCache.applyEarlierPage(
					chatId,
					page.transcriptViewId,
					requestBeforeOrdinal,
					page,
				);
			},
		});
		this.#snapshots = new TranscriptSnapshotLoader(this, {
			isCurrentLoad: epoch => epoch === this.#loadEpoch,
			onHistoryUnavailable: (chatId, history) => this.#setUnavailableHistory(chatId, history),
			onSnapshotResendCandidates: options.onSnapshotResendCandidates,
			growVisibleWindow: () => this.growExpandedVisibleWindow(),
			resetVisibleWindow: () => {
				this.expandedVisibleStartOrdinal = null;
				this.visibleMessageCount = Math.min(this.visibleMessageCount, INITIAL_VISIBLE_MESSAGES);
			},
			onApplied: (kind, types) => this.feedMutations.record(kind, types),
		});
	}

	hasPendingAnchorDemand(direction: 'earlier' | 'later'): boolean {
		void this.pagingRevision;
		return this.#pageLoader.hasPending(direction);
	}

	isPageLoading(direction: 'earlier' | 'later'): boolean {
		return this.#pageLoader.isLoading(direction);
	}

	async recoverTranscriptCursorAhead(chatId: string, transcriptViewId: string): Promise<void> {
		if (this.options.recoverTranscript) {
			await this.options.recoverTranscript(chatId, transcriptViewId);
			return;
		}
		if (this.activeChatId !== chatId || this.transcriptViewId !== transcriptViewId) return;
		this.transcriptCache.remove(chatId);
		this.clearMessages();
		await this.loadMessages(chatId);
	}

	getCursor(): ChatCursor {
		const cached = this.activeChatId
			? this.transcriptCache.readAppliedCursor(this.activeChatId)
			: null;
		const lastOrdinal = cached
			&& !cached.stale
			&& cached.transcriptViewId === this.transcriptViewId
			? Math.min(cached.lastOrdinal, this.lastOrdinal)
			: Math.min(this.loadedThroughOrdinal, this.lastOrdinal);
		return { transcriptViewId: this.transcriptViewId, lastOrdinal };
	}

	applyMessages(
		chatId: string,
		transcriptViewId: string,
		messages: TranscriptMessage[],
		firstOrdinal: number,
		lastOrdinal: number,
	): MessageApplyResult {
		if (this.historyState.kind !== 'complete') {
			this.transcriptCache.markStale(chatId);
			return 'gap-detected';
		}
		const append = { firstOrdinal, lastOrdinal, messages };
		const bufferedBatch = { transcriptViewId, ...append };
		if (this.#commitBuffer) {
			this.transcriptCache.applyMessages(chatId, transcriptViewId, append);
			this.#commitBuffer.batches.push(bufferedBatch);
			return 'applied';
		}
		if (this.transcriptViewId && transcriptViewId !== this.transcriptViewId) {
			this.#invalidatePageLoad();
			this.transcriptCache.markStale(chatId);
			return 'view-changed';
		}
		const result = this.transcriptCache.applyMessages(chatId, transcriptViewId, append);
		return this.#applyCommittedAppend(
			chatId,
			transcriptViewId,
			messages,
			firstOrdinal,
			lastOrdinal,
			result,
		);
	}

	applySharedCommit(commit: SharedTranscriptCommit): MessageApplyResult {
		const {
			chatId,
			transcriptViewId,
			messages,
			firstOrdinal,
			lastOrdinal,
			outcome,
		} = commit;
		if (this.historyState.kind !== 'complete') return 'gap-detected';
		const bufferedBatch = {
			transcriptViewId,
			messages,
			firstOrdinal,
			lastOrdinal,
		};
		if (this.#commitBuffer) {
			this.#commitBuffer.batches.push(bufferedBatch);
			return 'applied';
		}
		if (this.transcriptViewId && transcriptViewId !== this.transcriptViewId) {
			this.#invalidatePageLoad();
			return 'view-changed';
		}
		return this.#applyCommittedAppend(
			chatId,
			transcriptViewId,
			messages,
			firstOrdinal,
			lastOrdinal,
			outcome,
		);
	}

	applySharedOverlayMutation(mutation: ConversationTranscriptOverlayMutation): void {
		if (!mutation.feedStructureChanged) return;
		this.growExpandedVisibleWindow();
		this.feedMutations.record('presentation-structure');
	}

	#applyCommittedAppend(
		chatId: string,
		transcriptViewId: string,
		messages: TranscriptMessage[],
		firstOrdinal: number,
		lastOrdinal: number,
		result: ChatTranscriptApplyResult,
	): MessageApplyResult {
		if (result.status === 'view-changed') {
			this.#invalidatePageLoad();
			this.transcriptCache.markStale(chatId);
			return 'view-changed';
		}
		if (result.status !== 'applied') {
			const gapDetails =
				result.status === 'gap-detected'
					? ` expected=${result.expectedOrdinal} received=${result.receivedOrdinal}`
					: '';
			console.warn(
				`[chat-state] transcript apply failed chat=${chatId} generation=${transcriptViewId} status=${result.status}${gapDetails}`,
			);
			return 'gap-detected';
		}
		const appliedFrontierOrdinal = Math.min(this.loadedThroughOrdinal, this.lastOrdinal);
		const append = { firstOrdinal, lastOrdinal, messages };
		const responseMessageTypes = responseMessageTypesAfter(messages, appliedFrontierOrdinal);
		const observedHeadAdvanced = result.lastOrdinal > this.lastOrdinal;
		this.lastOrdinal = Math.max(this.lastOrdinal, result.lastOrdinal);
		if (this.hasLaterMessages && firstOrdinal > appliedFrontierOrdinal + 1) {
			const cacheStateChanged = result.changed || observedHeadAdvanced;
			this.transcriptViewId = transcriptViewId;
			if (this.entries.length > 0 && this.loadStatus !== 'error') {
				this.loadStatus = 'loaded';
			}
			if (cacheStateChanged) {
				this.feedMutations.record('live-append', responseMessageTypes);
			}
			return this.#finishAppliedAppend(chatId, messages);
		}
		const previousEntryCount = this.entries.length;
		const applied = applyTranscriptAppend(this.entries, append, appliedFrontierOrdinal);
		let entriesChanged = applied.status === 'applied' && applied.changed;
		if (applied.status === 'applied') {
			this.transcriptViewId = transcriptViewId;
			if (applied.messages !== this.entries) this.setAppendedEntries(applied.messages);
			this.loadedThroughOrdinal = applied.lastOrdinal;
			this.hasLaterMessages = this.loadedThroughOrdinal < this.lastOrdinal;
			if (entriesChanged && this.isUserScrolledUp && !this.combineMessages) {
				const appendedCount = Math.max(0, this.entries.length - previousEntryCount);
				this.visibleMessageCount = Math.min(
					this.displayMessageCount,
					this.visibleMessageCount + appendedCount,
				);
			}
		} else {
			const restored = this.#snapshots.restoreCache(chatId);
			if (!restored || restored.transcriptViewId !== transcriptViewId) return 'gap-detected';
			this.#invalidatePageLoad();
			entriesChanged = true;
			this.transcriptViewId = restored.transcriptViewId;
			this.entries = retainTranscriptEntries(restored.messages, 'later');
			this.lastOrdinal = restored.lastOrdinal;
			this.loadedThroughOrdinal = restored.lastOrdinal;
			this.nextBeforeOrdinal = restored.nextBeforeOrdinal;
			this.hasEarlierMessages = restored.nextBeforeOrdinal !== null;
			this.hasLaterMessages = false;
			this.#pageLoader.seedRestoredAnchorTarget(chatId);
		}
		if (entriesChanged) this.growExpandedVisibleWindow();
		if (this.entries.length > 0 && this.loadStatus !== 'error') {
			this.loadStatus = 'loaded';
		}
		if (entriesChanged) {
			this.feedMutations.record('live-append', responseMessageTypes);
		}
		return this.#finishAppliedAppend(chatId, messages);
	}

	#finishAppliedAppend(chatId: string, messages: TranscriptMessage[]): 'applied' {
		this.options.onRecoveredMessages?.(chatId, messages);
		return 'applied';
	}

	beginSnapshotLoad(chatId = this.activeChatId): number {
		const epoch = this.#beginLoadEpoch();
		if (this.#commitBuffer?.owner !== 'snapshot') {
			this.#settledSnapshotState = {
				loadStatus: this.loadStatus,
				loadError: this.loadError,
				errorEpoch: this.#errorEpoch,
				replayClearable: this.#loadErrorReplayClearable,
			};
		}
		this.#snapshotChatId = chatId;
		this.#commitBuffer = { owner: 'snapshot', batches: this.#commitBuffer?.batches ?? [] };
		this.isLoadingMessages = true;
		this.loadStatus = 'loading';
		this.loadError = null;
		this.#loadErrorReplayClearable = false;
		return epoch;
	}

	abortSnapshotLoad(epoch: number): void {
		if (epoch !== this.#loadEpoch) return;
		const chatId = this.#snapshotChatId ?? this.activeChatId;
		const settled = this.#settledSnapshotState;
		const buffered = this.#takeBufferedBatches();
		this.#settledSnapshotState = null;
		this.#snapshotChatId = null;
		this.isLoadingMessages = false;
		if (settled) {
			this.loadStatus = settled.loadStatus;
			this.loadError = settled.loadError;
			this.#loadErrorReplayClearable = settled.replayClearable;
		}
		if (!chatId) return;
		const cached = this.transcriptCache.readAppliedCursor(chatId);
		const supersedesPanel = cached && !cached.stale && (
			(this.transcriptViewId !== '' && cached.transcriptViewId !== this.transcriptViewId)
			|| buffered.some(batch => batch.transcriptViewId !== cached.transcriptViewId)
		);
		if (supersedesPanel) return;
		if (this.#replayBufferedBatches(chatId, buffered) !== 'applied') {
			this.transcriptCache.markStale(chatId);
		}
	}

	failSnapshotLoad(
		chatId: string,
		epoch: number,
		message: string,
		replayClearable: boolean,
	): boolean {
		if (!this.#finishFailedSnapshotLoad(chatId, epoch)) return false;
		this.#errorEpoch += 1;
		this.loadStatus = 'error';
		this.loadError = message;
		this.#loadErrorReplayClearable = replayClearable;
		return true;
	}

	get errorEpoch(): number {
		return this.#errorEpoch;
	}

	captureReconnectReplayError(): TranscriptReplayErrorCapture | null {
		if (this.historyState.kind !== 'complete') return null;
		if (this.loadStatus === 'error' && this.#loadErrorReplayClearable) {
			return { transcriptViewId: this.transcriptViewId, errorEpoch: this.#errorEpoch };
		}
		const settled = this.#settledSnapshotState;
		if (
			this.isLoadingMessages
			&& this.#commitBuffer?.owner === 'snapshot'
			&& settled?.loadStatus === 'error'
			&& settled.replayClearable
		) {
			return { transcriptViewId: this.transcriptViewId, errorEpoch: settled.errorEpoch };
		}
		return null;
	}

	clearReconnectReplayError(transcriptViewId: string, errorEpoch: number): boolean {
		if (
			this.isLoadingMessages
			|| this.loadStatus !== 'error'
			|| !this.#loadErrorReplayClearable
			|| this.transcriptViewId !== transcriptViewId
			|| this.#errorEpoch !== errorEpoch
			|| !this.#hasContinuousView(transcriptViewId)
		) return false;
		this.loadStatus = this.entries.length === 0 ? 'empty' : 'loaded';
		this.loadError = null;
		this.#loadErrorReplayClearable = false;
		return true;
	}

	#hasContinuousView(transcriptViewId: string): boolean {
		if (!this.activeChatId || this.historyState.kind !== 'complete') return false;
		const coversHead = (!this.hasLaterMessages && this.loadedThroughOrdinal === this.lastOrdinal)
			|| (this.entries.length === 0 && this.lastOrdinal === 0);
		if (!coversHead) return false;
		const cursor = this.transcriptCache.readAppliedCursor(this.activeChatId);
		return cursor !== null
			&& !cursor.stale
			&& cursor.transcriptViewId === transcriptViewId
			&& cursor.lastOrdinal === this.lastOrdinal;
	}

	#finishFailedSnapshotLoad(chatId: string, epoch: number): boolean {
		if (epoch !== this.#loadEpoch) return false;
		if (this.activeChatId && this.activeChatId !== chatId) {
			this.abortSnapshotLoad(epoch);
			return false;
		}

		const buffered = this.#takeBufferedBatches();
		this.#settledSnapshotState = null;
		this.#snapshotChatId = null;
		this.isLoadingMessages = false;
		if (this.#replayBufferedBatches(chatId, buffered) !== 'applied') {
			this.transcriptCache.markStale(chatId);
		}
		return true;
	}

	#takeBufferedBatches(): TranscriptAppendBatch[] {
		const buffered = this.#commitBuffer?.batches ?? [];
		this.#commitBuffer = null;
		return buffered;
	}

	#replayBatch(chatId: string, batch: TranscriptAppendBatch): MessageApplyResult {
		return this.applyMessages(
			chatId,
			batch.transcriptViewId,
			batch.messages,
			batch.firstOrdinal,
			batch.lastOrdinal,
		);
	}

	#replayBufferedBatches(chatId: string, buffered: readonly TranscriptAppendBatch[]): MessageApplyResult {
		for (const batch of buffered) {
			const result = this.#replayBatch(chatId, batch);
			if (result !== 'applied') return result;
		}
		return 'applied';
	}

	installCachedSnapshot(chatId: string): PageApplyResult {
		return this.#snapshots.installCachedSnapshot(chatId);
	}

	snapshotHandoffGuard(): () => boolean {
		const selectionRevision = this.#windowSelectionRevision;
		return () => this.#windowSelectionRevision === selectionRevision
			&& this.#activeWindowNavigationEpoch !== this.#windowNavigationEpoch;
	}

	setFromPage(
		chatId: string,
		page: TranscriptWindowPage,
		epoch: number,
		requiredInstallMode?: 'replace',
		demanded?: DemandedTranscriptWindow,
	): PageApplyResult {
		if (epoch !== this.#loadEpoch) return 'stale';

		const buffered = this.#takeBufferedBatches();
		const hasBufferedGenerationChange = buffered.some(
			(batch) => batch.transcriptViewId !== page.transcriptViewId,
		);
		if (hasBufferedGenerationChange) {
			this.#invalidatePageLoad();
			this.isLoadingMessages = false;
			return 'view-changed';
		}

		this.invalidatePendingHistoryLoad();
		this.historyState = { kind: 'complete' };
		const installMode = requiredInstallMode ?? transcriptSnapshotInstallMode(this, chatId, page);
		if (installMode === 'replace') this.#invalidatePageLoad();
		this.#snapshots.installWindow(chatId, page, installMode);
		this.options.onRecoveredMessages?.(chatId, page.messages);
		if (requiredInstallMode === 'replace') this.#windowSelectionRevision += 1;
		if (page.resendCandidates !== undefined) {
			this.#snapshots.publishResendCandidates(chatId, page.resendCandidates, demanded?.page ?? page);
		}
		if (this.combineMessages) {
			if (installMode === 'preserve-window') this.#pageLoader.seed('earlier', null);
			else if (demanded?.finalChunk) this.#pageLoader.seedAnchorSnapshot(chatId, demanded.finalChunk);
			else this.#pageLoader.seedRestoredAnchorTarget(chatId);
		}
		this.loadStatus = this.entries.length === 0 ? 'empty' : 'loaded';
		this.loadError = null;
		this.#loadErrorReplayClearable = false;
		this.isLoadingMessages = false;
		const result = this.#replayBufferedBatches(chatId, buffered);
		if (result === 'applied') {
			this.#settledSnapshotState = null;
			this.#snapshotChatId = null;
		} else {
			this.transcriptCache.markStale(chatId);
		}
		return result;
	}

	loadMessages(chatId: string, options: ChatLoadMessagesOptions = {}): Promise<ChatMessage[]> {
		return this.#snapshots.load(chatId, options);
	}

	async loadEarlierPage(
		chatId: string,
		options?: TranscriptPageLoadOptions,
	): Promise<TranscriptPageLoadResult> {
		return this.#pageLoader.load('earlier', chatId, options);
	}

	async loadLaterPage(
		chatId: string,
		options?: TranscriptPageLoadOptions,
	): Promise<TranscriptPageLoadResult> {
		return this.#pageLoader.load('later', chatId, options);
	}

	registerScriptRequestCoordinator(coordinator: ScriptRequestPageCoordinator): () => void {
		this.#scriptRequestCoordinator = coordinator;
		return () => {
			if (this.#scriptRequestCoordinator === coordinator) this.#scriptRequestCoordinator = null;
		};
	}

	async loadScriptRequestWindow(target: ScriptRequestTarget): Promise<ScriptRequestLoadStatus> {
		const load = (applicationGate: TranscriptPageApplicationGate | undefined) =>
			this.#loadScriptRequestPages(target, applicationGate);
		const coordinator = this.#scriptRequestCoordinator;
		return coordinator ? coordinator.loadScriptRequest(target, load) : load(undefined);
	}

	#loadScriptRequestPages(
		target: ScriptRequestTarget,
		applicationGate: TranscriptPageApplicationGate | undefined,
	): Promise<ScriptRequestLoadStatus> {
		return loadScriptRequestPages(
			target,
			{
				entries: () => this.entries,
				visibleRows: () => this.visibleRows,
				nextBeforeOrdinal: () => this.nextBeforeOrdinal,
				hasEarlierMessages: () => this.hasEarlierMessages,
				hasBufferedRows: () => this.hasEarlierRowsToReveal,
				revealEarlierRows: () => this.revealEarlierLoadedRows(),
				currentIdentity: () => {
					if (!this.activeChatId || !this.transcriptViewId) return null;
					return {
						chatId: this.activeChatId,
						transcriptViewId: this.transcriptViewId,
						surfaceRevision: this.windowRevision,
					};
				},
				loadEarlierPage: (options) =>
					this.loadEarlierPage(target.chatId, {
						...(options.applicationGate ? { applicationGate: options.applicationGate } : {}),
						rawFetchBudget: options.rawFetchBudget,
						...(options.targetOrdinal !== undefined
							? { targetOrdinal: options.targetOrdinal }
							: {}),
					}),
			},
			{ ...(applicationGate ? { applicationGate } : {}) },
		);
	}

	regroup(chatId: string, enabled: boolean): void {
		this.combineMessages = enabled;
		this.#loadEpoch += 1;
		if (this.#commitBuffer?.owner === 'snapshot') {
			const buffered = this.#takeBufferedBatches();
			this.#settledSnapshotState = null;
			this.#snapshotChatId = null;
			this.isLoadingMessages = false;
			this.loadStatus = this.transcriptViewId ? 'loaded' : 'idle';
			if (this.#replayBufferedBatches(chatId, buffered) !== 'applied') {
				this.transcriptCache.markStale(chatId);
			}
		}
		this.#invalidatePageLoad();
		this.invalidatePendingWindowNavigation();
		this.windowRevision += 1;
		this.expandedVisibleStartOrdinal = null;
		this.revealAllLoadedMessages();
		this.#pageLoader.seedRestoredAnchorTarget(chatId);
		this.feedMutations.record('presentation-structure');
	}

	invalidatePendingHistoryLoad(): void {
		if (this.combineMessages) this.#pageLoader.suspend();
		else this.#pageLoader.invalidate();
	}

	invalidatePendingWindowNavigation(): void {
		this.#windowNavigationEpoch += 1;
		if (typeof this.#commitBuffer?.owner === 'number') this.#drainNavigationBuffer(this.#commitBuffer.owner);
	}

	suspendForParking(): boolean {
		const chatId = this.activeChatId;
		if (!chatId || !this.transcriptViewId || this.entries.length === 0) return false;
		const cached = this.transcriptCache.readAppliedCursor(chatId);
		if (!cached || cached.stale || cached.transcriptViewId !== this.transcriptViewId) {
			return false;
		}

		this.#loadEpoch += 1;
		this.#windowNavigationEpoch += 1;
		this.#pageLoader.suspend();
		const buffered = this.#takeBufferedBatches();
		this.#settledSnapshotState = null;
		this.#snapshotChatId = null;
		this.isLoadingMessages = false;
		for (const batch of buffered) {
			if (batch.transcriptViewId !== this.transcriptViewId) return false;
			const result = this.#applyCommittedAppend(
				chatId,
				batch.transcriptViewId,
				batch.messages,
				batch.firstOrdinal,
				batch.lastOrdinal,
				{ status: 'applied', changed: true, lastOrdinal: batch.lastOrdinal },
			);
			if (result !== 'applied') return false;
		}
		this.loadStatus = 'loaded';
		return this.lastOrdinal === cached.lastOrdinal;
	}

	#invalidatePageLoad(): void {
		this.#pageLoader.invalidate();
	}

	clearMessages(): void {
		this.#resetToEmptyTranscript();
		this.loadStatus = 'idle';
		this.historyState = { kind: 'complete' };
		this.feedMutations.record('replacement');
	}

	invalidatePendingLoads(): void {
		this.#invalidatePageLoad();
		this.#loadEpoch += 1;
		this.#windowNavigationEpoch += 1;
		this.#commitBuffer = null;
		this.#settledSnapshotState = null;
		this.#snapshotChatId = null;
		this.isLoadingMessages = false;
	}

	#resetToEmptyTranscript(): void {
		this.invalidatePendingLoads();
		this.expandedVisibleStartOrdinal = null;
		this.windowRevision += 1;
		this.#windowSelectionRevision += 1;
		this.entries = [];
		this.transcriptViewId = '';
		this.lastOrdinal = 0;
		this.nextBeforeOrdinal = null;
		this.loadedThroughOrdinal = 0;
		this.hasEarlierMessages = false;
		this.hasLaterMessages = false;
		this.loadError = null;
		this.#loadErrorReplayClearable = false;
	}

	async navigateToWindow(
		chatId: string,
		target: TranscriptWindowTarget,
	): Promise<TranscriptWindowLoadResult> {
		if (!chatId || this.activeChatId !== chatId) return 'invalidated';
		this.invalidatePendingWindowNavigation();
		if (this.#commitBuffer?.owner === 'snapshot') return 'invalidated';
		const alreadyAtTarget = target === 'latest'
			? !this.hasLaterMessages
			: !this.hasEarlierMessages;

		const windowNavigationEpoch = ++this.#windowNavigationEpoch;
		const loadEpoch = this.#beginLoadEpoch();
		this.#invalidatePageLoad();
		this.isLoadingMessages = false;
		if (alreadyAtTarget) {
			this.#pageLoader.seedRestoredAnchorTarget(chatId);
			return 'loaded';
		}

		const transcriptViewId = this.transcriptViewId;
		this.#activeWindowNavigationEpoch = windowNavigationEpoch;
		const read = this.transcriptCache.trackSnapshotRead(chatId);
		this.#commitBuffer = { owner: windowNavigationEpoch, batches: [] };
		const isCurrent = () => windowNavigationEpoch === this.#windowNavigationEpoch && loadEpoch === this.#loadEpoch
			&& this.activeChatId === chatId && this.transcriptViewId === transcriptViewId && read.isCurrent();
		try {
			const knownHeads = [{ transcriptViewId, lastOrdinal: this.lastOrdinal }];
			const cachedCursor = this.transcriptCache.readAppliedCursor(chatId);
			if (cachedCursor) knownHeads.push(cachedCursor);
			const throughOrdinal = target === 'initial' ? this.lastOrdinal : undefined;
			const result = await loadTranscriptPageDemand({
				request: planTranscriptPage(this.combineMessages, {
					chatId, transcriptViewId, direction: target === 'latest' ? 'backward' : 'forward', throughOrdinal,
				}),
				throughOrdinal, isCurrent, knownHeads,
			});
			if (result.kind === 'invalidated') return 'invalidated';
			if (result.kind === 'view-changed' || result.kind === 'cursor-ahead') {
				await this.recoverTranscriptCursorAhead(chatId, transcriptViewId);
				return 'invalidated';
			}
			if (result.kind === 'unavailable') {
				this.#setUnavailableHistory(chatId, result.response.historyState);
				return 'loaded';
			}
			if (target === 'latest') {
				const cached = this.#snapshots.restoreCache(chatId);
				const latest = mergeCachedLatestWindow(result.page, cached);
				const applied = this.setFromPage(chatId, latest, loadEpoch, 'replace', result);
				if (applied === 'view-changed' || applied === 'gap-detected') {
					void this.loadMessages(chatId).catch(error => console.error('Failed to reload the transcript', error));
				}
				return applied === 'applied' ? 'loaded' : 'invalidated';
			}
			this.#replaceWindowPage(result.page);
			if (result.finalChunk) this.#pageLoader.seedAnchorSnapshot(chatId, result.finalChunk);
			return 'loaded';
		} catch (error) {
			if (!isCurrent()) return 'invalidated';
			console.error(`Error loading ${target} messages:`, error);
			return 'failed';
		} finally {
			read.release();
			this.#drainNavigationBuffer(windowNavigationEpoch);
			if (this.#activeWindowNavigationEpoch === windowNavigationEpoch) {
				this.#activeWindowNavigationEpoch = null;
			}
		}
	}

	#drainNavigationBuffer(owner: number): void {
		if (this.#commitBuffer?.owner !== owner) return;
		const buffered = this.#takeBufferedBatches();
		const chatId = this.activeChatId;
		if (!chatId) return;
		if (this.#replayBufferedBatches(chatId, buffered) !== 'applied') {
			void this.loadMessages(chatId).catch(error => console.error('Failed to reload the transcript', error));
		}
	}

	async navigateToRow(
		target: TranscriptRowTarget,
		signal: AbortSignal,
		ownsNavigation: () => boolean,
	): Promise<TranscriptRowWindowResult> {
		if (signal.aborted || !ownsNavigation() || this.activeChatId !== target.chatId)
			return 'cancelled';
		if (!this.transcriptViewId) throw new Error('Transcript has not loaded');
		if (this.transcriptViewId !== target.transcriptViewId) return 'view-changed';
		this.invalidatePendingWindowNavigation();
		if (this.#commitBuffer?.owner === 'snapshot') return 'unavailable';
		const windowEpoch = ++this.#windowNavigationEpoch;
		const loadEpoch = this.#beginLoadEpoch();
		this.#invalidatePageLoad();
		const ownsWindow = () =>
			!signal.aborted &&
			ownsNavigation() &&
			this.activeChatId === target.chatId &&
			windowEpoch === this.#windowNavigationEpoch;
		this.#activeWindowNavigationEpoch = windowEpoch;
		try {
			const result = await loadTranscriptRowPage(target, signal);
			if (!ownsWindow()) return 'cancelled';
			if (loadEpoch !== this.#loadEpoch) return 'unavailable';
			if (this.transcriptViewId !== target.transcriptViewId || result.kind === 'view-changed')
				return 'view-changed';
			if (result.kind !== 'loaded') return result.kind;
			this.#replaceWindowPage({
				...result.page,
				lastOrdinal: Math.max(this.lastOrdinal, result.page.lastOrdinal),
			});
			return 'loaded';
		} finally {
			if (this.#activeWindowNavigationEpoch === windowEpoch) this.#activeWindowNavigationEpoch = null;
		}
	}

	#replaceWindowPage(page: TranscriptPage): void {
		this.expandedVisibleStartOrdinal = null;
		this.windowRevision += 1;
		this.#windowSelectionRevision += 1;
		const { retainedMessages, nextBeforeOrdinal } = this.#snapshots.retainWindow(
			page.messages,
			'earlier',
			page.nextBeforeOrdinal,
		);
		this.entries = retainedMessages;
		this.lastOrdinal = page.lastOrdinal;
		this.nextBeforeOrdinal = nextBeforeOrdinal;
		this.loadedThroughOrdinal = page.pageNewestOrdinal;
		this.hasEarlierMessages = nextBeforeOrdinal !== null;
		this.hasLaterMessages = page.pageNewestOrdinal < page.lastOrdinal;
		if (!this.combineMessages) this.visibleMessageCount = retainedMessages.length;
		if (this.hasLaterMessages) this.isUserScrolledUp = true;
		this.loadStatus = page.messages.length === 0 ? 'empty' : 'loaded';
		this.loadError = null;
		this.#loadErrorReplayClearable = false;
		if (this.activeChatId) this.options.onRecoveredMessages?.(this.activeChatId, page.messages);
		this.feedMutations.record('replacement');
	}

	#beginLoadEpoch(): number {
		return ++this.#loadEpoch;
	}

	resetForNewChat(): void {
		this.clearMessages();
		this.visibleMessageCount = INITIAL_VISIBLE_MESSAGES;
		this.isUserScrolledUp = false;
	}

	#setUnavailableHistory(
		chatId: string,
		historyState: Exclude<ChatHistoryState, { kind: 'complete' }>,
	): void {
		this.activeChatId = chatId;
		this.transcriptCache.remove(chatId);
		this.#resetToEmptyTranscript();
		this.visibleMessageCount = INITIAL_VISIBLE_MESSAGES;
		this.loadStatus = 'loaded';
		this.historyState = historyState;
		this.feedMutations.record('replacement');
	}

	activateChat(chatId: string | null): ChatRestoreResult | null {
		this.activeChatId = chatId;
		this.resetForNewChat();
		if (!chatId) return null;
		const restored = this.#snapshots.restoreCache(chatId);
		if (!restored) return null;
		const retainedMessages = retainTranscriptEntries(restored.messages, 'later');
		this.entries = retainedMessages;
		this.transcriptViewId = restored.transcriptViewId;
		this.lastOrdinal = restored.lastOrdinal;
		this.loadedThroughOrdinal = restored.lastOrdinal;
		this.nextBeforeOrdinal = restored.nextBeforeOrdinal;
		this.hasEarlierMessages = restored.nextBeforeOrdinal !== null;
		this.hasLaterMessages = false;
		this.loadStatus = retainedMessages.length === 0 ? 'empty' : 'loaded';
		if (!restored.stale) this.#pageLoader.seedRestoredAnchorTarget(chatId);
		return { count: retainedMessages.length, stale: restored.stale };
	}

}
