import {
	CHAT_MESSAGES_MAX_LIMIT,
	isRelationallyValidBoundedTranscriptPage,
	type CompleteChatHistoryResponse,
	type ResendCandidate,
	type TranscriptMessage,
	type TranscriptPage,
	type TranscriptReadPurpose,
	type UnavailableChatHistoryResponse,
} from '$shared/chat-view';
import {
	TRANSCRIPT_ANCHOR_TARGET,
	isTranscriptAnchor,
	transcriptAnchorContinuation,
	transcriptAnchorWindow,
	type TranscriptAnchorPage,
	type TranscriptAnchorRequest,
} from '$shared/transcript-anchor-page';
import { getChatMessages, getCombinedChatMessages, type ChatMessagesRequest } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import type { ChatCursor } from './active-transcript-port.js';
import { consumeTranscriptRawFetch, type TranscriptRawFetchBudget } from './transcript-page-progress.js';

const VISIBLE_PAGE_SIZE = 50;

type CompletePage = CompleteChatHistoryResponse;
type PageRequest = ChatMessagesRequest | TranscriptAnchorRequest;
type WindowPage = TranscriptPage & { resendCandidates: ResendCandidate[] };

export interface DemandedTranscriptWindow {
	page: WindowPage;
	finalChunk?: TranscriptAnchorPage;
}

type Failure =
	| { kind: 'unavailable'; response: UnavailableChatHistoryResponse }
	| { kind: 'view-changed' }
	| { kind: 'cursor-ahead'; transcriptViewId?: string }
	| { kind: 'invalidated' };

interface Demand {
	request: PageRequest;
	isCurrent(): boolean;
	signal?: AbortSignal;
	throughOrdinal?: number;
	knownHeads?: readonly ChatCursor[];
	isDisjoint?: (page: TranscriptPage) => boolean;
	onPageValidated?: (beforeOrdinal: number, page: CompletePage) => void;
	rawFetchBudget?: TranscriptRawFetchBudget;
	targetOrdinal?: number;
}

type DemandResult =
	| Failure
	| ({ kind: 'complete' } & DemandedTranscriptWindow);

export function planTranscriptPage(combineMessages: boolean, options: {
	chatId: string;
	transcriptViewId?: string;
	direction: 'backward' | 'forward';
	cursorOrdinal?: number;
	throughOrdinal?: number;
	minimumLimit?: number;
	purpose?: TranscriptReadPurpose;
}): PageRequest {
	const { chatId, direction, transcriptViewId, cursorOrdinal, purpose } = options;
	const identity = {
		chatId,
		...(transcriptViewId ? { transcriptViewId } : {}),
		...(purpose ? { purpose } : {}),
	};
	if (combineMessages) {
		return {
			...identity, direction, anchorsRemaining: TRANSCRIPT_ANCHOR_TARGET,
			...(cursorOrdinal === undefined ? {} : { cursorOrdinal }),
		};
	}
	const limit = Math.max(VISIBLE_PAGE_SIZE, options.minimumLimit ?? 0);
	if (!Number.isSafeInteger(limit) || limit > CHAT_MESSAGES_MAX_LIMIT) {
		throw new TypeError('Transcript visible limit is invalid');
	}
	if (direction === 'backward' && cursorOrdinal === undefined) return { ...identity, limit };
	if (!transcriptViewId) throw new Error('Transcript demand has no view');
	if (direction === 'forward') {
		return forwardRequest(chatId, transcriptViewId, cursorOrdinal ?? 0, options.throughOrdinal, limit);
	}
	return { chatId, transcriptViewId, limit, beforeOrdinal: cursorOrdinal };
}

function forwardRequest(
	chatId: string, transcriptViewId: string, after: number, through: number | undefined, remaining: number,
): ChatMessagesRequest {
	if (through === undefined || through <= after) throw new Error('Initial transcript demand completed without a page');
	const limit = Math.min(remaining, through - after);
	return { chatId, transcriptViewId, limit, beforeOrdinal: after + limit + 1 };
}

function fetchPage(request: PageRequest, signal?: AbortSignal) {
	if ('anchorsRemaining' in request) {
		return signal
			? getCombinedChatMessages(request, { signal })
			: getCombinedChatMessages(request);
	}
	return signal ? getChatMessages(request, { signal }) : getChatMessages(request);
}

async function readPage(request: PageRequest, options: Demand): Promise<
	Failure | { kind: 'complete'; page: CompletePage | TranscriptAnchorPage }
> {
	const anchored = 'anchorsRemaining' in request;
	try {
		const page = await fetchPage(request, options.signal);
		if (options.signal?.aborted || !options.isCurrent()) return { kind: 'invalidated' };
		if (page.transcriptViewId === undefined) return { kind: 'unavailable', response: page };
		if (request.transcriptViewId && page.transcriptViewId !== request.transcriptViewId) {
			return { kind: 'view-changed' };
		}
		if (anchored && options.knownHeads?.some(head => head.transcriptViewId === page.transcriptViewId
			&& page.lastOrdinal < head.lastOrdinal)) {
			return { kind: 'cursor-ahead', transcriptViewId: page.transcriptViewId };
		}
		return { kind: 'complete', page };
	} catch (error) {
		if (options.signal?.aborted) throw error;
		if (anchored && !options.isCurrent()) return { kind: 'invalidated' };
		if (!options.isCurrent()) throw error;
		if (error instanceof ApiError) {
			if (error.errorCode === 'STALE_TRANSCRIPT_VIEW') return { kind: 'view-changed' };
			if (anchored && error.errorCode === 'TRANSCRIPT_CURSOR_AHEAD') {
				return { kind: 'cursor-ahead', transcriptViewId: request.transcriptViewId };
			}
		}
		throw error;
	}
}

function extendWindow(previous: WindowPage, page: TranscriptPage, backward: boolean): WindowPage {
	const messages = backward ? [...page.messages, ...previous.messages] : [...previous.messages, ...page.messages];
	const nextBeforeOrdinal = backward ? page.nextBeforeOrdinal : previous.nextBeforeOrdinal;
	return {
		...previous, messages, nextBeforeOrdinal, hasMore: nextBeforeOrdinal !== null,
		pageOldestOrdinal: messages[0]?.ordinal ?? 0,
		pageNewestOrdinal: backward ? previous.pageNewestOrdinal : page.pageNewestOrdinal,
	};
}

const DISJOINT_SNAPSHOT_RAW_SPAN_TARGET = 200;

function anchorContinuation(chunk: TranscriptAnchorPage, page: WindowPage, options: Demand) {
	if (chunk.pageStatus !== 'partial' || 'cursorOrdinal' in options.request) return null;
	const span = page.pageNewestOrdinal + 1 - (page.nextBeforeOrdinal ?? 1);
	if (page.messages.length && (span >= DISJOINT_SNAPSHOT_RAW_SPAN_TARGET || !options.isDisjoint?.(page))) return null;
	return transcriptAnchorContinuation(chunk);
}

function visibleContinuation(page: CompletePage, remaining: number, options: Demand): ChatMessagesRequest | null {
	if (remaining <= 0) return null;
	const { chatId, transcriptViewId, nextBeforeOrdinal, pageNewestOrdinal } = page;
	if (options.throughOrdinal !== undefined) {
		return pageNewestOrdinal >= options.throughOrdinal ? null
			: forwardRequest(chatId, transcriptViewId, pageNewestOrdinal, options.throughOrdinal, remaining);
	}
	if (nextBeforeOrdinal === null || (options.targetOrdinal !== undefined
		&& nextBeforeOrdinal <= options.targetOrdinal && options.targetOrdinal <= pageNewestOrdinal)) return null;
	return { chatId, transcriptViewId, limit: remaining, beforeOrdinal: nextBeforeOrdinal };
}

function anchorWindow(chunk: TranscriptAnchorPage): WindowPage {
	if (chunk.startOrdinal < chunk.endOrdinal || chunk.watermarkOrdinal === 0) {
		return { ...transcriptAnchorWindow(chunk), resendCandidates: chunk.resendCandidates };
	}
	const nextBeforeOrdinal = chunk.startOrdinal > 1 ? chunk.startOrdinal : null;
	return {
		transcriptViewId: chunk.transcriptViewId,
		messages: chunk.messages,
		lastOrdinal: chunk.lastOrdinal,
		pageOldestOrdinal: 0,
		pageNewestOrdinal: chunk.endOrdinal - 1,
		nextBeforeOrdinal,
		hasMore: nextBeforeOrdinal !== null,
		resendCandidates: chunk.resendCandidates,
	};
}

function validateVisiblePage(chunk: CompletePage, request: PageRequest, options: Demand): void {
	if ('anchorsRemaining' in request) throw new Error('Unexpected visible history response');
	validateDemandPage(chunk, request);
	if (request.beforeOrdinal === undefined) return;
	if (options.throughOrdinal !== undefined) {
		const after = request.beforeOrdinal - chunk.limit - 1;
		if (chunk.pageNewestOrdinal <= after || chunk.messages.some(entry => entry.ordinal <= after)) {
			throw new Error('Later transcript page did not advance the loaded window');
		}
	}
	options.onPageValidated?.(request.beforeOrdinal, chunk);
}

export async function loadTranscriptPageDemand(options: Demand): Promise<DemandResult> {
	let request = options.request;
	let accumulated: WindowPage | undefined;
	while (!options.signal?.aborted && options.isCurrent()) {
		const result = await readPage(request, options);
		if (options.signal?.aborted) throw options.signal.reason;
		if (!options.isCurrent()) return { kind: 'invalidated' };
		if (result.kind !== 'complete') return result;
		const chunk = result.page;
		const anchored = 'anchorsRemaining' in chunk;
		if (!anchored) validateVisiblePage(chunk, request, options);
		const page = anchored ? anchorWindow(chunk) : chunk;
		const backward = anchored ? chunk.direction === 'backward' : options.throughOrdinal === undefined;
		if (!accumulated) accumulated = page;
		else if (!anchored || chunk.startOrdinal < chunk.endOrdinal) {
			accumulated = extendWindow(accumulated, page, backward);
		}
		if (anchored) {
			const next = anchorContinuation(chunk, accumulated, options);
			if (!next) return { kind: 'complete', page: accumulated, finalChunk: chunk };
			request = next;
		} else {
			const lastOrdinal = Math.max(accumulated.lastOrdinal, chunk.lastOrdinal, options.throughOrdinal ?? 0);
			accumulated = { ...accumulated, lastOrdinal };
			const next = visibleContinuation(chunk, chunk.limit - chunk.messages.length, options);
			if (!next || !consumeTranscriptRawFetch(options.rawFetchBudget)) return { kind: 'complete', page: accumulated };
			request = next;
		}
	}
	if (options.signal?.aborted) throw options.signal.reason;
	return { kind: 'invalidated' };
}

function validateDemandPage(page: CompletePage, request: ChatMessagesRequest): void {
	const requestLimit = request.limit ?? VISIBLE_PAGE_SIZE;
	const effectiveLimit = Math.min(requestLimit, CHAT_MESSAGES_MAX_LIMIT);
	const effectiveBefore = Math.min(
		request.beforeOrdinal ?? page.lastOrdinal + 1,
		page.lastOrdinal + 1,
	);
	if (
		page.chatId !== request.chatId
		|| page.limit !== effectiveLimit
		|| page.messages.length > effectiveLimit
		|| page.pageNewestOrdinal !== effectiveBefore - 1
		|| !isRelationallyValidBoundedTranscriptPage(page, effectiveLimit)
	) {
		throw new Error('Transcript page did not make valid bounded progress');
	}
}

export function countTranscriptAnchors(
	entries: readonly TranscriptMessage[],
	before = Infinity,
): number {
	let anchors = 0;
	for (const entry of entries) {
		if (entry.ordinal >= before) break;
		if (isTranscriptAnchor(entry.message)) anchors += 1;
	}
	return anchors;
}
