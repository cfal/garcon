import type { ChatMessage } from '$shared/chat-types';
import type { ResendCandidate, TranscriptMessage } from '$shared/chat-view';
import type { ConversationFeedMutationClock } from '$lib/chat/transcript/conversation-feed-mutations.js';
import {
	ActiveTranscriptState,
	type ActiveTranscriptPort,
	type ChatCursor,
	type ChatLoadMessagesOptions,
	type ChatRestoreResult,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import type { LocalNoticeSource, LocalNoticeType } from '$lib/chat/transcript/local-notice.js';
import type { OptimisticUserInput, QueuedSteerReceipt } from '$lib/chat/transcript/optimistic-user-input.js';
import type { ChatExecutionControlState } from '$shared/chat-execution-control';
import type { ConversationPanelRegistry } from './conversation-panel-registry.svelte.js';

export class CurrentConversationPanelTranscript implements ActiveTranscriptPort {
	readonly transcriptCache;
	readonly #fallback;
	#fallbackLoadEpoch = 0;

	constructor(
		private readonly options: {
			panels: ConversationPanelRegistry;
			getSelectedChatId: () => string | null;
		},
	) {
		this.transcriptCache = options.panels.transcriptCache;
		this.#fallback = new ActiveTranscriptState(this.transcriptCache, null, {
			onRecoveredMessages: options.panels.observeRecoveredMessages,
			onSnapshotResendCandidates: (chatId, candidates, frontier) => {
				options.panels.publishSnapshotResendCandidates(chatId, candidates, frontier);
			},
		});
	}

	get activeChatId(): string | null {
		return this.#current()?.chatId ?? this.#fallback.activeChatId;
	}

	set activeChatId(chatId: string | null) {
		if (!this.#current()) this.#fallback.activeChatId = chatId;
	}

	get entries(): readonly TranscriptMessage[] {
		return this.#transcript().entries;
	}

	get rowIndex() {
		return this.#transcript().rowIndex;
	}

	get visibleOptimisticInputs() {
		return this.#transcript().visibleOptimisticInputs;
	}

	get resendCandidates(): readonly ResendCandidate[] {
		const chatId = this.options.getSelectedChatId();
		return chatId ? (this.options.panels.overlayFor(chatId)?.includedResendCandidates ?? []) : [];
	}

	get excludedResendOrdinals(): readonly number[] {
		const chatId = this.options.getSelectedChatId();
		return chatId ? (this.options.panels.overlayFor(chatId)?.excludedResendOrdinals ?? []) : [];
	}

	get chatMessages(): ChatMessage[] {
		return this.#transcript().chatMessages;
	}

	get displayMessages(): ChatMessage[] {
		return this.#transcript().displayMessages;
	}

	get displayRows() {
		return this.#transcript().displayRows;
	}

	get transcriptViewId(): string {
		return this.#transcript().transcriptViewId;
	}

	get lastOrdinal(): number {
		return this.#transcript().lastOrdinal;
	}

	get hasEarlierMessages(): boolean {
		return this.#transcript().hasEarlierMessages;
	}

	get hasLaterMessages(): boolean {
		return this.#transcript().hasLaterMessages;
	}

	get isLoadingMessages(): boolean {
		return this.#transcript().isLoadingMessages;
	}

	get loadStatus() {
		return this.#transcript().loadStatus;
	}

	get feedMutationClock(): ConversationFeedMutationClock {
		return this.#transcript().feedMutationClock;
	}

	get isUserScrolledUp(): boolean {
		return this.#transcript().isUserScrolledUp;
	}

	set isUserScrolledUp(value: boolean) {
		this.#transcript().isUserScrolledUp = value;
	}

	getCursor(): ChatCursor {
		return this.#transcript().getCursor();
	}

	getCursorForChat(chatId: string): ChatCursor {
		const panel = this.#panelForChat(chatId);
		if (panel) return panel.transcript.getCursor();
		if (this.#fallback.activeChatId === chatId) return this.#fallback.getCursor();
		const cursor = this.transcriptCache.readAppliedCursor(chatId);
		return {
			transcriptViewId: cursor?.transcriptViewId ?? '',
			lastOrdinal: cursor?.lastOrdinal ?? 0,
		};
	}

	captureSubmissionTranscript(chatId: string) {
		const { transcriptViewId } = this.getCursorForChat(chatId);
		const panels = this.options.panels;
		const overlay = panels.overlayFor(chatId);
		const excludedResendOrdinals = [...(overlay?.excludedResendOrdinals ?? [])];
		return {
			transcriptViewId,
			excludedResendOrdinals,
			clearSubmittedExclusions: (submittedViewId: string) => {
				if (!excludedResendOrdinals.length || panels.overlayFor(chatId) !== overlay) return;
				if (this.getCursorForChat(chatId).transcriptViewId !== submittedViewId) return;
				panels.clearResendExclusions(chatId, { transcriptViewId: submittedViewId, excludedResendOrdinals });
			},
		};
	}

	getKnownHeadForChat(chatId: string): ChatCursor {
		const transcript = this.#panelForChat(chatId)?.transcript;
		if (transcript) return { transcriptViewId: transcript.transcriptViewId, lastOrdinal: transcript.lastOrdinal };
		const cached = this.transcriptCache.get(chatId);
		return { transcriptViewId: cached?.transcriptViewId ?? '', lastOrdinal: cached?.lastOrdinal ?? 0 };
	}

	applyMessages(
		chatId: string,
		transcriptViewId: string,
		messages: TranscriptMessage[],
		firstOrdinal: number,
		lastOrdinal: number,
		resendCandidates: ResendCandidate[] = [],
	): 'applied' | 'view-changed' | 'gap-detected' {
		const result = this.options.panels.applyCommittedBatch({
			chatId,
			transcriptViewId,
			messages,
			firstOrdinal,
			lastOrdinal,
			resendCandidates,
			noticeRevision: this.options.panels.noticeRevisionFor(chatId),
		});
		if (result.kind === 'applied') {
			return result.localRecoverySurfaceIds.length === 0 ? 'applied' : 'gap-detected';
		}
		return result.outcome.status === 'view-changed' ? 'view-changed' : 'gap-detected';
	}

	setResendCandidates(candidates: readonly ResendCandidate[]): void {
		const chatId = this.options.getSelectedChatId();
		if (chatId) this.options.panels.replaceResendCandidates(chatId, candidates);
	}

	excludeResendCandidate(ordinal: number): void {
		const chatId = this.options.getSelectedChatId();
		if (chatId) this.options.panels.excludeResendCandidate(chatId, ordinal);
	}

	clearResendExclusions(): void {
		const chatId = this.options.getSelectedChatId();
		if (chatId) this.options.panels.clearResendExclusions(chatId);
	}

	async loadMessages(chatId: string, options?: ChatLoadMessagesOptions): Promise<ChatMessage[]> {
		const panel = this.#panelForChat(chatId);
		if (!panel) {
			const epoch = ++this.#fallbackLoadEpoch;
			const { promise, resolve, reject } = Promise.withResolvers<ChatMessage[]>();
			const detach = this.options.panels.onFallbackRestart(() => {
				detach();
				if (epoch !== this.#fallbackLoadEpoch) return;
				this.#fallbackLoadEpoch += 1;
				this.#fallback.regroup(chatId, false);
				resolve(this.loadMessages(chatId, options));
			});
			void this.#fallback.loadMessages(chatId, options).then(messages => {
				if (epoch === this.#fallbackLoadEpoch && this.#fallback.activeChatId === chatId) {
					for (const mounted of this.options.panels.panelsForChat(chatId)) {
						mounted.installInitialSnapshot();
					}
				}
				return this.#panelForChat(chatId)?.transcript.chatMessages ?? messages;
			}).finally(detach).then(resolve, reject);
			return promise;
		}
		await this.options.panels.loadChatSnapshot(chatId, options);
		return this.#panelForChat(chatId)?.transcript.chatMessages ?? panel.transcript.chatMessages;
	}

	appendLocalNotice(noticeType: LocalNoticeType, content: string): void {
		const chatId = this.options.getSelectedChatId();
		if (chatId) this.options.panels.appendLocalNotice(chatId, noticeType, content);
	}

	async recoverViewReplacement(chatId: string, previousViewId: string): Promise<void> {
		if (!this.options.panels.resetForViewReplacement(chatId, previousViewId)) return;
		this.discardChat(chatId);
		if (!this.hasMountedPresentation(chatId)) {
			if (this.options.getSelectedChatId() !== chatId) return;
			this.#fallback.activateChat(chatId);
		}
		await this.loadMessages(chatId, { purpose: 'activation' });
	}

	appendLocalNoticeForChat(chatId: string, noticeType: LocalNoticeType, content: string, source?: LocalNoticeSource): void {
		this.options.panels.appendLocalNotice(chatId, noticeType, content, source);
	}

	appendServerNotice(chatId: string, noticeType: LocalNoticeType, content: string): void {
		this.options.panels.appendServerNotice(chatId, noticeType, content);
	}

	clearLocalNotices(): void {
		const chatId = this.options.getSelectedChatId();
		if (chatId) this.options.panels.clearNotices(chatId);
	}

	clearLocalNoticesForChat(chatId: string, throughRevision?: number): void {
		this.options.panels.clearNotices(chatId, throughRevision);
	}

	noticeRevisionForChat(chatId: string): number {
		return this.options.panels.noticeRevisionFor(chatId);
	}

	upsertOptimisticUserInput(input: OptimisticUserInput): void {
		this.options.panels.upsertOptimisticInput(input.chatId, input);
	}

	markOptimisticUserInputDelivered(chatId: string, clientMessageId: string): void {
		this.options.panels.markOptimisticInputDelivered(chatId, clientMessageId);
	}

	acceptQueuedSteer(chatId: string, receipt: QueuedSteerReceipt, control: ChatExecutionControlState | null): void {
		this.options.panels.reconcileQueuedSteers(chatId, control, receipt);
	}

	anchorUnconfirmedSteer(chatId: string, clientMessageId: string): void {
		this.options.panels.anchorUnconfirmedSteer(chatId, clientMessageId);
	}

	clearOptimisticUserInput(chatId: string, clientMessageId: string): void {
		this.options.panels.clearOptimisticInput(chatId, clientMessageId);
	}

	discardChat(chatId: string): void {
		if (this.#fallback.activeChatId === chatId) this.#activateFallback(null);
	}

	hasMountedPresentation(chatId: string): boolean {
		return this.options.panels.panelsForChat(chatId).length > 0;
	}

	activateChat(chatId: string | null): ChatRestoreResult | null {
		if (!chatId) return this.#activateFallback(null);
		if (this.#current()?.chatId === chatId) return null;
		return this.#activateFallback(chatId);
	}

	#activateFallback(chatId: string | null): ChatRestoreResult | null {
		this.#fallbackLoadEpoch += 1;
		return this.#fallback.activateChat(chatId);
	}

	revealAllLoadedMessages(): void {
		this.#transcript().revealAllLoadedMessages();
	}

	#current() {
		return this.options.panels.composerPanel;
	}

	#panelForChat(chatId: string) {
		const current = this.#current();
		if (current?.chatId === chatId) return current;
		return this.options.panels.panelsForChat(chatId)[0] ?? null;
	}

	#transcript(): ActiveTranscriptState {
		return this.#current()?.transcript ?? this.#fallback;
	}
}
