import type { ResendCandidate } from '$shared/chat-view';
import {
	ActiveTranscriptState,
	INITIAL_VISIBLE_MESSAGES,
	type ActiveTranscriptPort,
	type ActiveTranscriptStateOptions,
} from '../active-transcript-state.svelte.js';
import { ChatTranscriptCache } from '../chat-transcript-cache.svelte.js';
import {
	ConversationTranscriptOverlayStore,
	type ConversationTranscriptOverlayMutation,
} from '../conversation-transcript-overlay-store.svelte.js';
import type { LocalNoticeType } from '../local-notice.js';
import type { OptimisticUserInput } from '../optimistic-user-input.js';
import type { TranscriptWindowPage } from '../transcript-window-loader.js';

export function seedTranscript(
	transcript: ActiveTranscriptState,
	chatId: string,
	transcriptViewId: string,
	messages: TranscriptWindowPage['messages'],
	options: Omit<TranscriptWindowPage, 'transcriptViewId' | 'messages' | 'pageNewestOrdinal'> & { pageNewestOrdinal?: number },
): void {
	transcript.resetForNewChat();
	transcript.activeChatId = chatId;
	const result = transcript.setFromPage(chatId, {
		...options,
		transcriptViewId,
		messages,
		pageNewestOrdinal: options.pageNewestOrdinal ?? options.lastOrdinal,
		resendCandidates: options.resendCandidates ?? [],
	}, transcript.beginSnapshotLoad());
	if (result !== 'applied') throw new Error(`Cannot seed transcript: ${result}`);
}

export class OverlayBackedTranscript extends ActiveTranscriptState implements ActiveTranscriptPort {
	readonly overlays: ConversationTranscriptOverlayStore;

	constructor(
		cache = new ChatTranscriptCache({ limit: INITIAL_VISIBLE_MESSAGES }),
		options: ActiveTranscriptStateOptions = {},
		private readonly overlayChatId = 'chat-1',
	) {
		const overlays = new ConversationTranscriptOverlayStore();
		super(cache, overlays.forChat(overlayChatId), {
			...options,
			onRecoveredMessages: (chatId, messages) => {
				this.#apply(overlays.clearEchoedInputs(chatId, messages));
				options.onRecoveredMessages?.(chatId, messages);
			},
			onSnapshotResendCandidates: (chatId, candidates, frontier) => {
				overlays.publishSnapshotResendCandidates(chatId, candidates, frontier);
				options.onSnapshotResendCandidates?.(chatId, candidates, frontier);
			},
		});
		this.overlays = overlays;
	}

	setResendCandidates(candidates: readonly ResendCandidate[]): void {
		this.#apply(this.overlays.replaceResendCandidates(this.overlayChatId, candidates));
	}

	excludeResendCandidate(ordinal: number): void {
		this.#apply(this.overlays.excludeResendCandidate(this.overlayChatId, ordinal));
	}

	clearResendExclusions(): void {
		this.#apply(this.overlays.clearResendExclusions(this.overlayChatId));
	}

	appendLocalNotice(noticeType: LocalNoticeType, content: string): void {
		this.#apply(this.overlays.appendLocalNotice(this.overlayChatId, noticeType, content));
	}

	appendServerNotice(chatId: string, noticeType: LocalNoticeType, content: string): void {
		this.#apply(this.overlays.appendServerNotice(chatId, noticeType, content));
	}

	clearLocalNotices(): void {
		this.#apply(this.overlays.clearNoticesThrough(this.overlayChatId));
	}

	upsertOptimisticUserInput(input: OptimisticUserInput): void {
		this.#apply(this.overlays.upsertOptimisticInput(input.chatId, input, this.lastOrdinal));
	}

	markOptimisticUserInputDelivered(chatId: string, clientMessageId: string): void {
		this.#apply(this.overlays.markOptimisticInputDelivered(chatId, clientMessageId));
	}

	clearOptimisticUserInput(chatId: string, clientMessageId: string): void {
		this.#apply(this.overlays.clearOptimisticInput(chatId, clientMessageId));
	}

	#apply(mutation: ConversationTranscriptOverlayMutation | null): void {
		if (mutation) this.applySharedOverlayMutation(mutation);
	}
}
