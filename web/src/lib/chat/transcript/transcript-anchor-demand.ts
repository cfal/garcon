import type {
	ResendCandidate,
	TranscriptMessage,
	TranscriptPage,
	UnavailableChatHistoryResponse,
} from '$shared/chat-view';
import {
	isCompleteTranscriptAnchorResponse,
	isTranscriptAnchor,
	transcriptAnchorContinuation,
	transcriptAnchorWindow,
	type TranscriptAnchorPage,
	type TranscriptAnchorRequest,
	type TranscriptAnchorResponse,
} from '$shared/transcript-anchor-page';
import { getCombinedChatMessages } from '$lib/api/chats.js';
import { ApiError } from '$lib/api/client.js';
import { ToolResultMessage, parseGarconScriptResultContent } from '$shared/chat-types';
import type { ChatCursor } from './active-transcript-port.js';
import type {
	TranscriptPageApplicationGate,
	TranscriptPageLoadResult,
	TranscriptRawFetchBudget,
} from './transcript-page-progress.js';
import type { ChatDisplayRow, ChatTranscriptRow } from './transcript-row-projection.js';

export interface ScriptRequestTarget {
	readonly chatId: string;
	readonly transcriptViewId: string;
	readonly toolId: string;
	readonly requestOrdinal: number;
}

export type ScriptRequestLoadStatus =
	| 'loaded'
	| 'cap-reached'
	| 'unavailable'
	| 'view-changed'
	| 'cancelled'
	| 'failed';

export const SCRIPT_REQUEST_MAX_RAW_RESPONSES = 5;

export interface ScriptRequestPageCoordinator {
	loadScriptRequest(
		target: ScriptRequestTarget,
		load: (applicationGate: TranscriptPageApplicationGate | undefined) => Promise<ScriptRequestLoadStatus>,
	): Promise<ScriptRequestLoadStatus>;
}

export interface ScriptRequestLoadHost {
	entries(): readonly TranscriptMessage[];
	visibleRows(): readonly ChatDisplayRow[];
	nextBeforeOrdinal(): number | null;
	hasEarlierMessages(): boolean;
	hasBufferedRows(): boolean;
	revealEarlierRows(): boolean;
	currentIdentity(): {
		readonly chatId: string;
		readonly transcriptViewId: string;
		readonly surfaceRevision?: number;
	} | null;
	loadEarlierPage(options: {
		applicationGate?: TranscriptPageApplicationGate;
		rawFetchBudget: TranscriptRawFetchBudget;
		targetOrdinal?: number;
	}): Promise<TranscriptPageLoadResult>;
}

export interface ScriptRequestLoadOptions {
	applicationGate?: TranscriptPageApplicationGate;
}

type ScriptRequestVisibleState = 'paired' | 'mismatch' | 'pending' | 'stale';

function rowViewMatches(row: ChatTranscriptRow, transcriptViewId: string): boolean {
	return row.ordinal !== undefined && row.id === `${transcriptViewId}:${row.ordinal}`;
}

function scriptResultRowMatches(row: ChatDisplayRow, target: ScriptRequestTarget): row is ChatTranscriptRow {
	if (row.kind !== 'message' || row.ordinal === undefined) return false;
	if (!rowViewMatches(row, target.transcriptViewId)) return false;
	if (!(row.message instanceof ToolResultMessage) || row.message.toolId !== target.toolId) return false;
	const content = parseGarconScriptResultContent(row.message.content);
	return content !== null
		&& content.requestViewId === target.transcriptViewId
		&& content.requestOrdinal === target.requestOrdinal;
}

function scriptResultRowIds(rows: readonly ChatDisplayRow[], target: ScriptRequestTarget): string[] {
	return rows.filter((row) => scriptResultRowMatches(row, target)).map((row) => row.id);
}

function hasAgentSwitchBetween(rows: readonly ChatDisplayRow[], startIndex: number, endIndex: number): boolean {
	for (let index = startIndex + 1; index < endIndex; index += 1) {
		const row = rows[index];
		if (row.kind === 'message' && row.message.type === 'agent-switch') return true;
	}
	return false;
}

function visibleScriptRequestState(
	rows: readonly ChatDisplayRow[],
	target: ScriptRequestTarget,
	resultRowIds: ReadonlySet<string>,
): ScriptRequestVisibleState {
	const results = rows.filter(
		(row): row is ChatTranscriptRow =>
			scriptResultRowMatches(row, target) && resultRowIds.has(row.id),
	);
	if (results.length === 0) return 'stale';
	const requestIndex = rows.findIndex(
		(row) =>
			row.kind === 'message'
			&& row.ordinal === target.requestOrdinal
			&& rowViewMatches(row, target.transcriptViewId),
	);
	if (requestIndex === -1) {
		return results.every((row) => (row.ordinal ?? 0) <= target.requestOrdinal)
			? 'mismatch'
			: 'pending';
	}
	const requestRow = rows[requestIndex];
	if (requestRow.kind !== 'message') return 'mismatch';
	const message = requestRow.message;
	if (message.type !== 'garcon-script-tool-use' || message.toolId !== target.toolId) return 'mismatch';
	for (const result of results) {
		if (result.ordinal === undefined || result.ordinal <= target.requestOrdinal) continue;
		const resultIndex = rows.findIndex(
			(row) => row.kind === 'message' && row.id === result.id,
		);
		if (resultIndex === -1 || resultIndex <= requestIndex) continue;
		if (hasAgentSwitchBetween(rows, requestIndex, resultIndex)) continue;
		return 'paired';
	}
	return 'mismatch';
}

function visibleStateStatus(state: ScriptRequestVisibleState): ScriptRequestLoadStatus | null {
	if (state === 'paired') return 'loaded';
	if (state === 'mismatch') return 'unavailable';
	if (state === 'stale') return 'cancelled';
	return null;
}

function identityStatus(
	identity: ReturnType<ScriptRequestLoadHost['currentIdentity']>,
	target: ScriptRequestTarget,
	surfaceRevision: number | undefined,
): ScriptRequestLoadStatus | null {
	if (!identity || identity.chatId !== target.chatId) return 'cancelled';
	if (identity.transcriptViewId !== target.transcriptViewId) return 'view-changed';
	if (
		surfaceRevision !== undefined
		&& identity.surfaceRevision !== undefined
		&& identity.surfaceRevision !== surfaceRevision
	) {
		return 'cancelled';
	}
	return null;
}

async function awaitApplicationGate(
	applicationGate: TranscriptPageApplicationGate | undefined,
): Promise<ScriptRequestLoadStatus | null> {
	if (!applicationGate) return null;
	return (await applicationGate()) === 'apply' ? null : 'cancelled';
}

function validTranscriptOrdinal(entry: TranscriptMessage | undefined): entry is TranscriptMessage {
	return Boolean(
		entry
		&& Number.isSafeInteger(entry.ordinal)
		&& entry.ordinal >= 1,
	);
}

function contiguousEarlierPrepend(
	before: readonly TranscriptMessage[],
	after: readonly TranscriptMessage[],
	beforeOrdinal: number,
): boolean {
	if (after === before) return true;
	if (before.length === 0) {
		let previousOrdinal = 0;
		for (const entry of after) {
			if (
				!validTranscriptOrdinal(entry)
				|| entry.ordinal >= beforeOrdinal
				|| entry.ordinal <= previousOrdinal
			) {
				return false;
			}
			previousOrdinal = entry.ordinal;
		}
		return true;
	}
	const firstOriginal = before[0];
	if (!firstOriginal) return false;
	const spanStart = after.findIndex((entry) => entry.ordinal === firstOriginal.ordinal);
	if (spanStart === -1) return false;
	const spanEnd = spanStart + before.length;
	if (spanEnd > after.length) return false;
	for (let index = 0; index < before.length; index += 1) {
		if (after[spanStart + index] !== before[index]) return false;
	}
	let previousOrdinal = 0;
	for (let index = 0; index < spanStart; index += 1) {
		const entry = after[index];
		if (
			!validTranscriptOrdinal(entry)
			|| entry.ordinal >= beforeOrdinal
			|| entry.ordinal <= previousOrdinal
		) {
			return false;
		}
		previousOrdinal = entry.ordinal;
	}
	if (spanStart > 0 && previousOrdinal >= firstOriginal.ordinal) return false;
	const lastOriginal = before[before.length - 1];
	let previousTailOrdinal = lastOriginal?.ordinal ?? firstOriginal.ordinal;
	for (let index = spanEnd; index < after.length; index += 1) {
		const entry = after[index];
		if (
			!validTranscriptOrdinal(entry)
			|| entry.ordinal <= previousTailOrdinal
		) {
			return false;
		}
		previousTailOrdinal = entry.ordinal;
	}
	return true;
}

export async function loadScriptRequestPages(
	target: ScriptRequestTarget,
	host: ScriptRequestLoadHost,
	options: ScriptRequestLoadOptions = {},
): Promise<ScriptRequestLoadStatus> {
	const applicationGate = options.applicationGate;
	const initialIdentity = host.currentIdentity();
	const surfaceRevision = initialIdentity?.surfaceRevision;
	const initialStatus = identityStatus(initialIdentity, target, surfaceRevision);
	if (initialStatus) return initialStatus;
	const resultRowIds = new Set(scriptResultRowIds(host.visibleRows(), target));
	if (resultRowIds.size === 0) return 'cancelled';
	const currentStatus = (): ScriptRequestLoadStatus | null => {
		const identity = identityStatus(host.currentIdentity(), target, surfaceRevision);
		if (identity) return identity;
		return visibleStateStatus(visibleScriptRequestState(host.visibleRows(), target, resultRowIds));
	};

	while (host.hasBufferedRows()) {
		const gateStatus = await awaitApplicationGate(applicationGate);
		if (gateStatus) {
			return identityStatus(host.currentIdentity(), target, surfaceRevision) ?? gateStatus;
		}
		const status = currentStatus();
		if (status) return status;
		if (!host.revealEarlierRows()) break;
	}

	const rawFetchBudget: TranscriptRawFetchBudget = {
		remaining: SCRIPT_REQUEST_MAX_RAW_RESPONSES,
	};
	while (true) {
		const status = currentStatus();
		if (status) return status;
		if (!host.hasEarlierMessages()) return 'unavailable';
		const beforeOrdinal = host.nextBeforeOrdinal();
		if (beforeOrdinal === null || beforeOrdinal <= target.requestOrdinal) return 'unavailable';
		if (rawFetchBudget.remaining <= 0) return 'cap-reached';
		const beforeEntries = host.entries();
		const result = await host.loadEarlierPage({
			applicationGate,
			rawFetchBudget,
			targetOrdinal: target.requestOrdinal,
		});
		const afterStatus = currentStatus();
		if (afterStatus) return afterStatus;
		if (result === 'failed') return 'failed';
		if (result === 'invalidated') return 'cancelled';
		const afterEntries = host.entries();
		const afterOrdinal = host.nextBeforeOrdinal();
		if (!contiguousEarlierPrepend(beforeEntries, afterEntries, beforeOrdinal)) {
			return 'unavailable';
		}
		if (afterEntries === beforeEntries && afterOrdinal === beforeOrdinal) {
			return rawFetchBudget.remaining <= 0 ? 'cap-reached' : 'unavailable';
		}
		if (afterOrdinal !== null && afterOrdinal >= beforeOrdinal) return 'unavailable';
		if (afterOrdinal === null || !host.hasEarlierMessages()) return 'unavailable';
		if (afterOrdinal <= target.requestOrdinal) return 'unavailable';
	}
}

const DISJOINT_SNAPSHOT_RAW_SPAN_TARGET = 200;

interface TranscriptAnchorReadOptions {
	loadPage?: typeof getCombinedChatMessages;
	knownHeads?: readonly ChatCursor[];
}

export type TranscriptAnchorChunkResult =
	| { kind: 'complete'; page: TranscriptAnchorPage }
	| { kind: 'unavailable'; response: UnavailableChatHistoryResponse }
	| { kind: 'view-changed'; transcriptViewId?: string }
	| { kind: 'cursor-ahead'; transcriptViewId?: string }
	| { kind: 'invalidated' };

export async function loadTranscriptAnchorChunk(
	request: TranscriptAnchorRequest,
	isCurrent: () => boolean,
	options: TranscriptAnchorReadOptions = {},
): Promise<TranscriptAnchorChunkResult> {
	let response: TranscriptAnchorResponse;
	try {
		response = await (options.loadPage ?? getCombinedChatMessages)(request);
	} catch (error) {
		if (!isCurrent()) return { kind: 'invalidated' };
		if (error instanceof ApiError) {
			if (error.errorCode === 'STALE_TRANSCRIPT_VIEW')
				return { kind: 'view-changed', transcriptViewId: request.transcriptViewId };
			if (error.errorCode === 'TRANSCRIPT_CURSOR_AHEAD')
				return { kind: 'cursor-ahead', transcriptViewId: request.transcriptViewId };
		}
		throw error;
	}
	if (!isCurrent()) return { kind: 'invalidated' };
	if (!isCompleteTranscriptAnchorResponse(response)) return { kind: 'unavailable', response };
	if (options.knownHeads?.some(head => head.transcriptViewId === response.transcriptViewId
		&& response.lastOrdinal < head.lastOrdinal)) {
		return { kind: 'cursor-ahead', transcriptViewId: response.transcriptViewId };
	}
	return { kind: 'complete', page: response };
}

export interface TranscriptAnchorSnapshot {
	page: TranscriptPage & { resendCandidates: ResendCandidate[] };
	finalChunk: TranscriptAnchorPage;
}

export type TranscriptAnchorSnapshotResult =
	| ({ kind: 'complete' } & TranscriptAnchorSnapshot)
	| Exclude<TranscriptAnchorChunkResult, { kind: 'complete' }>;

export async function loadTranscriptAnchorSnapshot(options: TranscriptAnchorReadOptions & {
	request: TranscriptAnchorRequest;
	isCurrent: () => boolean;
	isDisjoint?: (page: TranscriptPage) => boolean;
}): Promise<TranscriptAnchorSnapshotResult> {
	let request = options.request;
	let accumulated: TranscriptAnchorSnapshot['page'] | undefined;
	while (options.isCurrent()) {
		const result = await loadTranscriptAnchorChunk(request, options.isCurrent, options);
		if (result.kind !== 'complete') return result;
		const chunk = result.page;
		if (!accumulated) {
			accumulated = { ...transcriptAnchorWindow(chunk), resendCandidates: chunk.resendCandidates };
		} else if (chunk.startOrdinal < chunk.endOrdinal) {
			const backward = chunk.direction === 'backward';
			const messages = backward
				? [...chunk.messages, ...accumulated.messages]
				: [...accumulated.messages, ...chunk.messages];
			let nextBeforeOrdinal = accumulated.nextBeforeOrdinal;
			if (backward) nextBeforeOrdinal = chunk.startOrdinal > 1 ? chunk.startOrdinal : null;
			accumulated = {
				...accumulated,
				messages,
				nextBeforeOrdinal,
				hasMore: nextBeforeOrdinal !== null,
				pageNewestOrdinal: backward ? accumulated.pageNewestOrdinal : chunk.endOrdinal - 1,
				pageOldestOrdinal: messages[0]?.ordinal ?? 0,
			};
		}
		const rawCount = accumulated.pageNewestOrdinal + 1 - (accumulated.nextBeforeOrdinal ?? 1);
		const continuation = transcriptAnchorContinuation(chunk);
		const shouldAccumulate = continuation && (
			accumulated.messages.length === 0 ||
			(rawCount < DISJOINT_SNAPSHOT_RAW_SPAN_TARGET && options.isDisjoint?.(accumulated))
		);
		if (!shouldAccumulate) return { kind: 'complete', page: accumulated, finalChunk: chunk };
		request = continuation;
	}
	return { kind: 'invalidated' };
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
