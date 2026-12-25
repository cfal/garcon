import { afterEach, beforeEach, vi } from 'vitest';
import { ApiError } from '$lib/api/client.js';
import { getChatMessages, getCombinedChatMessages } from '$lib/api/chats.js';
import type { ConversationLifecycleRegistry } from '$lib/chat/conversation/conversation-lifecycle-registry.svelte.js';
import { ConversationLifecycleState } from '$lib/chat/conversation/conversation-lifecycle-state.svelte.js';
import {
	ConversationPanelRegistry,
	type ConversationPanelDescriptor,
	type ConversationPanelPresentationPort,
	type ConversationPanelRegistration,
} from '$lib/chat/conversation/conversation-panel-registry.svelte.js';
import {
	ActiveTranscriptState,
	INITIAL_VISIBLE_MESSAGES,
	type ChatDisplayRow,
} from '$lib/chat/transcript/active-transcript-state.svelte.js';
import { ChatTranscriptCache } from '$lib/chat/transcript/chat-transcript-cache.svelte.js';
import type { ConversationPanelRestoreTarget } from '$lib/chat/transcript/conversation-panel-restore-target.js';
import type { ConversationScrollController } from '$lib/chat/transcript/conversation-scroll-controller.svelte.js';
import type {
	ConversationLayoutWaitResult,
	ConversationViewportFillResult,
	ConversationViewportIntentCancellationResult,
	ConversationViewportPort,
	ConversationViewportPosition,
	ConversationViewportTarget,
	ConversationViewportTargetResult,
	HiddenReadingRestoreResult,
} from '$lib/chat/transcript/conversation-viewport-port.js';
import { ConversationTranscriptOverlayStore } from '$lib/chat/transcript/conversation-transcript-overlay-store.svelte.js';
import type { ChatViewSurfaceId, WorkspaceWindowId } from '$lib/workspace/surface-types.js';
import {
	AssistantMessage,
	AssistantProgressMessage,
	BashToolUseMessage,
	ToolResultMessage,
	UserMessage,
	type ChatMessage,
} from '$shared/chat-types';
import {
	CHAT_MESSAGES_MAX_LIMIT,
	parseChatHistoryResponse,
	type ChatHistoryResponse,
	type ChatMessagesRequest,
	type TranscriptMessage,
	type TranscriptPage,
} from '$shared/chat-view';
import {
	isTranscriptAnchor,
	parseTranscriptAnchorResponse,
	type TranscriptAnchorPage,
	type TranscriptAnchorRequest,
	type TranscriptAnchorResponse,
} from '$shared/transcript-anchor-page';

const TIME = '2026-01-01T00:00:00.000Z';
const MAIN_SURFACE: ChatViewSurfaceId = 'chat-view:window-main';
const MAIN_WINDOW: WorkspaceWindowId = 'window-main';
const DEFAULT_ROW_LIMIT = 50;
const DEFAULT_VIEWPORT_HEIGHT_PX = 400;
const QUIET_TURNS = 3;

export type PagingMode = 'combined' | 'uncombined';
export const MODES: readonly { readonly mode: PagingMode }[] = [
	{ mode: 'uncombined' },
	{ mode: 'combined' },
];
export const ROW_HEIGHT_PX = 40;

export const CHAT_A = 'chat-a';
export const CHAT_B = 'chat-b';
export const VIEW_A = '11111111-1111-4111-8111-111111111111';
export const VIEW_B = '22222222-2222-4222-8222-222222222222';

export interface SyntheticChat {
	readonly chatId: string;
	transcriptViewId: string;
	rows: (ChatMessage | null)[];
}

export const hiddenRow = null;

export const userInput = (index: number): ChatMessage =>
	new UserMessage(TIME, `Synthetic input ${index}`);
export const assistantReply = (index: number): ChatMessage =>
	new AssistantMessage(TIME, `Synthetic reply ${index}`);
export const assistantProgress = (index: number): ChatMessage =>
	new AssistantProgressMessage(TIME, `Synthetic progress ${index}`);
export const toolCall = (index: number): ChatMessage =>
	new BashToolUseMessage(TIME, `synthetic-call-${index}`, `echo synthetic ${index}`);
export const toolResult = (index: number): ChatMessage =>
	new ToolResultMessage(
		TIME,
		`synthetic-call-${index}`,
		{ content: `Synthetic output ${index}` },
		false,
	);

export function rowsPerReply(toolCalls: number): number {
	return 2 + 2 * toolCalls;
}

export function ordinalRange(first: number, last: number): number[] {
	return Array.from({ length: last - first + 1 }, (_, index) => first + index);
}

export function presentedOrdinals(
	chat: SyntheticChat,
	first = 1,
	last = chat.rows.length,
): number[] {
	return chat.rows.flatMap((message, index) => {
		const ordinal = index + 1;
		return message !== null && ordinal >= first && ordinal <= last ? [ordinal] : [];
	});
}

export function rowsRead(limit: number, before?: number, chatId = CHAT_A): string {
	return requestLine({
		endpoint: 'rows',
		chatId,
		limit,
		...(before === undefined
			? {}
			: { beforeOrdinal: before, transcriptViewId: chatId === CHAT_A ? VIEW_A : VIEW_B }),
	});
}

export function anchorsRead(
	cursor?: number,
	direction: 'backward' | 'forward' = 'backward',
	chatId = CHAT_A,
	anchorsRemaining = 100,
): string {
	return requestLine({
		endpoint: 'anchors',
		chatId,
		direction,
		anchorsRemaining,
		...(cursor === undefined ? {} : { cursorOrdinal: cursor }),
		...(cursor !== undefined || direction === 'forward'
			? { transcriptViewId: chatId === CHAT_A ? VIEW_A : VIEW_B }
			: {}),
	});
}

export function newestRead(mode: PagingMode, transcriptViewId?: string): string {
	return mode === 'combined'
		? requestLine({
				endpoint: 'anchors',
				chatId: CHAT_A,
				direction: 'backward',
				anchorsRemaining: 100,
				...(transcriptViewId === undefined ? {} : { transcriptViewId }),
			})
		: requestLine({
				endpoint: 'rows',
				chatId: CHAT_A,
				limit: 50,
				...(transcriptViewId === undefined ? {} : { transcriptViewId }),
			});
}

function requestLine(note: TranscriptRequestNote): string {
	const purpose = note.purpose === undefined ? '' : `&purpose=${note.purpose}`;
	const view =
		note.transcriptViewId === undefined ? '' : `&transcriptViewId=${note.transcriptViewId}`;
	if (note.endpoint === 'rows') {
		const before = note.beforeOrdinal === undefined ? '' : `&before=${note.beforeOrdinal}`;
		return `GET messages?chat=${note.chatId}&limit=${note.limit}${before}${view}${purpose}`;
	}
	const cursor = note.cursorOrdinal === undefined ? '' : `&cursorOrdinal=${note.cursorOrdinal}`;
	return `POST combined-messages?chat=${note.chatId}&${note.direction}&anchorsRemaining=${note.anchorsRemaining}${cursor}${view}${purpose}`;
}

interface ChatIdentity {
	readonly chatId?: string;
	readonly transcriptViewId?: string;
}

interface ReplyChatOptions extends ChatIdentity {
	readonly replies: number;
	readonly toolCalls?: number;
	readonly hiddenRows?: number;
}

export function replyChat(options: ReplyChatOptions): SyntheticChat {
	const rows: (ChatMessage | null)[] = [];
	let call = 0;
	for (let reply = 1; reply <= options.replies; reply += 1) {
		rows.push(userInput(reply));
		for (let index = 0; index < (options.toolCalls ?? 0); index += 1) {
			call += 1;
			rows.push(toolCall(call), toolResult(call));
		}
		rows.push(assistantReply(reply));
		for (let index = 0; index < (options.hiddenRows ?? 0); index += 1) rows.push(hiddenRow);
	}
	return chatFromRows(rows, options);
}

export function chatFromRows(
	rows: readonly (ChatMessage | null)[],
	identity: ChatIdentity = {},
): SyntheticChat {
	return {
		chatId: identity.chatId ?? CHAT_A,
		transcriptViewId: identity.transcriptViewId ?? VIEW_A,
		rows: [...rows],
	};
}

export type TranscriptRequestNote =
	| {
			readonly endpoint: 'rows';
			readonly chatId: string;
			readonly limit: number;
			readonly beforeOrdinal?: number;
			readonly transcriptViewId?: string;
			readonly purpose?: 'activation';
	  }
	| {
			readonly endpoint: 'anchors';
			readonly chatId: string;
			readonly direction: 'backward' | 'forward';
			readonly anchorsRemaining: number;
			readonly cursorOrdinal?: number;
			readonly transcriptViewId?: string;
			readonly purpose?: 'activation';
	  };

class SyntheticTranscriptServer {
	beforeReply: ((request: TranscriptRequestNote) => Promise<void> | void) | null = null;
	readonly #chats = new Map<string, SyntheticChat>();
	readonly #requests: TranscriptRequestNote[] = [];
	readonly #frozen = new Map<TranscriptRequestNote, () => void>();
	#waiting = 0;

	add(chat: SyntheticChat): SyntheticChat {
		this.#chats.set(chat.chatId, chat);
		return chat;
	}

	chat(chatId: string): SyntheticChat {
		const chat = this.#chats.get(chatId);
		if (!chat) throw new Error(`Synthetic chat ${chatId} is unknown`);
		return chat;
	}

	append(chatId: string, rows: readonly (ChatMessage | null)[]): TranscriptMessage[] {
		const chat = this.chat(chatId);
		const entries: TranscriptMessage[] = [];
		rows.forEach((message, index) => {
			const ordinal = chat.rows.length + index + 1;
			if (message !== null) entries.push({ ordinal, message });
		});
		chat.rows.push(...rows);
		return entries;
	}

	replaceView(
		chatId: string,
		transcriptViewId: string,
		rows: readonly (ChatMessage | null)[],
	): void {
		const chat = this.chat(chatId);
		chat.transcriptViewId = transcriptViewId;
		chat.rows = [...rows];
	}

	newestPage(chatId: string, limit = DEFAULT_ROW_LIMIT): TranscriptPage {
		const chat = this.chat(chatId);
		const oldest = Math.max(1, chat.rows.length - limit + 1);
		const messages: TranscriptMessage[] = [];
		for (let ordinal = oldest; ordinal <= chat.rows.length; ordinal += 1) {
			const message = chat.rows[ordinal - 1];
			if (message !== null) messages.push({ ordinal, message });
		}
		return {
			transcriptViewId: chat.transcriptViewId,
			messages,
			lastOrdinal: chat.rows.length,
			pageOldestOrdinal: messages[0]?.ordinal ?? 0,
			pageNewestOrdinal: chat.rows.length,
			nextBeforeOrdinal: oldest > 1 ? oldest : null,
			hasMore: oldest > 1,
		};
	}

	requests(chatId?: string): TranscriptRequestNote[] {
		return this.#requests.filter((note) => chatId === undefined || note.chatId === chatId);
	}

	trail(chatId?: string): string[] {
		return this.requests(chatId).map(requestLine);
	}

	async whenQuiet(): Promise<void> {
		let quiet = 0;
		for (let turn = 0; turn < 400 && quiet < QUIET_TURNS; turn += 1) {
			await new Promise<void>((resolve) => setTimeout(resolve, 0));
			quiet = this.#waiting === 0 ? quiet + 1 : 0;
		}
		if (quiet < QUIET_TURNS) throw new Error('Transcript requests are still waiting for a reply');
	}

	serve(): void {
		vi.mocked(getChatMessages).mockImplementation(this.#readRows);
		vi.mocked(getCombinedChatMessages).mockImplementation(this.#readAnchors);
	}

	readRows(request: ChatMessagesRequest): Promise<ChatHistoryResponse> {
		return this.#readRows(request);
	}

	readAnchors(request: TranscriptAnchorRequest): Promise<TranscriptAnchorResponse> {
		return this.#readAnchors(request);
	}

	freezeWaitingReplies(): void {
		for (const freeze of this.#frozen.values()) freeze();
	}

	async #admit<Reply>(request: TranscriptRequestNote, reply: () => Reply): Promise<Reply> {
		this.#requests.push(request);
		this.#waiting += 1;
		let frozen: { value: Reply } | null = null;
		this.#frozen.set(request, () => {
			frozen = { value: reply() };
		});
		try {
			await this.beforeReply?.(request);
		} finally {
			this.#waiting -= 1;
			this.#frozen.delete(request);
		}
		return (frozen ?? { value: reply() }).value;
	}

	#currentChat(chatId: string): SyntheticChat {
		const chat = this.#chats.get(chatId);
		if (!chat) throw new ApiError(404, 'Session not found', 'SESSION_NOT_FOUND');
		return chat;
	}

	#assertCurrentView(chat: SyntheticChat, expected: string | undefined): void {
		if (expected !== undefined && expected !== chat.transcriptViewId) {
			throw new ApiError(409, 'Transcript view is no longer current', 'STALE_TRANSCRIPT_VIEW');
		}
	}

	#refuse(message: string): never {
		throw new ApiError(400, message, 'VALIDATION_FAILED');
	}

	#assertPositiveInteger(value: number | undefined, name: string): void {
		if (value !== undefined && (!Number.isSafeInteger(value) || value <= 0)) {
			this.#refuse(`${name} must be a positive integer`);
		}
	}

	#assertOrdinal(value: number | undefined, name: string): void {
		if (value !== undefined && (!Number.isSafeInteger(value) || value < 0)) {
			this.#refuse(`${name} must be a non-negative integer`);
		}
	}

	#validateRowsRequest(request: ChatMessagesRequest): void {
		this.#assertPositiveInteger(request.limit, 'limit');
		this.#assertPositiveInteger(request.beforeOrdinal, 'beforeOrdinal');
		if (request.beforeOrdinal !== undefined && request.transcriptViewId === undefined) {
			this.#refuse('transcriptViewId query parameter is required for earlier pages');
		}
		if (request.beforeOrdinal !== undefined && request.purpose !== undefined) {
			this.#refuse('activation purpose is valid only for newest history');
		}
	}

	#validateAnchorsRequest(request: TranscriptAnchorRequest): void {
		this.#assertOrdinal(request.anchorsRemaining, 'anchorsRemaining');
		this.#assertOrdinal(request.cursorOrdinal, 'cursorOrdinal');
		this.#assertOrdinal(request.watermarkOrdinal, 'watermarkOrdinal');
		if (request.anchorsRemaining > 200) this.#refuse('anchor budget exceeds maximum');
		if (request.cursorOrdinal !== undefined && request.transcriptViewId === undefined) {
			this.#refuse('cursor requires a view');
		}
		if (request.direction === 'backward' && request.cursorOrdinal === 0) {
			this.#refuse('backward cursor must be positive');
		}
		if (request.watermarkOrdinal !== undefined && request.cursorOrdinal === undefined) {
			this.#refuse('watermark requires a view and cursor');
		}
		if (request.watermarkOrdinal === Number.MAX_SAFE_INTEGER) {
			this.#refuse('watermark exceeds maximum');
		}
		if (
			request.watermarkOrdinal !== undefined &&
			request.cursorOrdinal !== undefined &&
			request.cursorOrdinal > request.watermarkOrdinal + (request.direction === 'backward' ? 1 : 0)
		) {
			this.#refuse('cursor exceeds watermark');
		}
		if (request.watermarkOrdinal === undefined && request.anchorsRemaining === 0) {
			this.#refuse('zero budget requires a continuation');
		}
		const initialBackward =
			request.direction === 'backward' &&
			request.cursorOrdinal === undefined &&
			request.watermarkOrdinal === undefined;
		if (request.purpose !== undefined && !initialBackward) {
			this.#refuse('activation requires initial backward history');
		}
	}

	readonly #readRows = (async (request: ChatMessagesRequest): Promise<ChatHistoryResponse> => {
		this.#validateRowsRequest(request);
		const limit = Math.min(request.limit ?? DEFAULT_ROW_LIMIT, CHAT_MESSAGES_MAX_LIMIT);
		return this.#admit(
			{
				endpoint: 'rows',
				chatId: request.chatId,
				limit,
				...(request.beforeOrdinal === undefined ? {} : { beforeOrdinal: request.beforeOrdinal }),
				...(request.transcriptViewId === undefined
					? {}
					: { transcriptViewId: request.transcriptViewId }),
				...(request.purpose === undefined ? {} : { purpose: request.purpose }),
			},
			() => this.#rowsReply(request, limit),
		);
	}) satisfies typeof getChatMessages;

	#rowsReply(request: ChatMessagesRequest, limit: number): ChatHistoryResponse {
		const chat = this.#currentChat(request.chatId);
		this.#assertCurrentView(chat, request.transcriptViewId);
		const head = chat.rows.length;
		const before = Math.min(request.beforeOrdinal ?? head + 1, head + 1);
		const oldest = Math.max(1, before - limit);
		const messages: TranscriptMessage[] = [];
		for (let ordinal = oldest; ordinal < before; ordinal += 1) {
			const message = chat.rows[ordinal - 1];
			if (message !== null) messages.push({ ordinal, message });
		}
		return parseChatHistoryResponse(request, {
			historyState: { kind: 'complete' },
			chatId: chat.chatId,
			transcriptViewId: chat.transcriptViewId,
			messages,
			resendCandidates: [],
			lastOrdinal: head,
			pageOldestOrdinal: messages[0]?.ordinal ?? 0,
			pageNewestOrdinal: before - 1,
			nextBeforeOrdinal: oldest > 1 ? oldest : null,
			hasMore: oldest > 1,
			limit,
		});
	}

	readonly #readAnchors = (async (
		request: TranscriptAnchorRequest,
	): Promise<TranscriptAnchorResponse> => {
		this.#validateAnchorsRequest(request);
		return this.#admit(
			{
				endpoint: 'anchors',
				chatId: request.chatId,
				direction: request.direction,
				anchorsRemaining: request.anchorsRemaining,
				...(request.cursorOrdinal === undefined ? {} : { cursorOrdinal: request.cursorOrdinal }),
				...(request.transcriptViewId === undefined
					? {}
					: { transcriptViewId: request.transcriptViewId }),
				...(request.purpose === undefined ? {} : { purpose: request.purpose }),
			},
			() => this.#anchorsReply(request),
		);
	}) satisfies typeof getCombinedChatMessages;

	#anchorsReply(request: TranscriptAnchorRequest): TranscriptAnchorResponse {
		const chat = this.#currentChat(request.chatId);
		this.#assertCurrentView(chat, request.transcriptViewId);
		const head = chat.rows.length;
		const watermark = request.watermarkOrdinal ?? head;
		const backward = request.direction === 'backward';
		const start = request.cursorOrdinal ?? (backward ? watermark + 1 : 0);
		if (watermark > head || start > head + (backward ? 1 : 0)) {
			throw new ApiError(
				409,
				'Transcript cursor is ahead of the current view',
				'TRANSCRIPT_CURSOR_AHEAD',
			);
		}
		let cursor = start;
		let anchorsRemaining = request.anchorsRemaining;
		let pageStatus: TranscriptAnchorPage['pageStatus'] = 'exhausted';
		const accepted: TranscriptMessage[] = [];
		const atEdge = () => (backward ? cursor === 1 : cursor === watermark);
		while (!atEdge()) {
			const ordinal = backward ? cursor - 1 : cursor + 1;
			const message = chat.rows[ordinal - 1] ?? null;
			const anchor = message !== null && isTranscriptAnchor(message);
			if (anchor && anchorsRemaining === 0) {
				pageStatus = 'complete';
				break;
			}
			cursor = ordinal;
			if (message === null) continue;
			accepted.push({ ordinal, message });
			if (anchor) anchorsRemaining -= 1;
		}
		return parseTranscriptAnchorResponse(request, {
			historyState: { kind: 'complete' },
			chatId: chat.chatId,
			transcriptViewId: chat.transcriptViewId,
			direction: request.direction,
			watermarkOrdinal: watermark,
			lastOrdinal: head,
			startOrdinal: backward ? cursor : start + 1,
			endOrdinal: backward ? start : cursor + 1,
			anchorsRemaining,
			pageStatus,
			messages: backward ? accepted.reverse() : accepted,
			resendCandidates: [],
		});
	}
}

interface ReadingPosition {
	readonly top: number | null;
	readonly bottom: number | null;
	readonly atEnd: boolean;
}

type ReadingPlace =
	| { readonly kind: 'live-end' }
	| { readonly kind: 'offset'; readonly px: number }
	| { readonly kind: 'row'; readonly id: string; readonly offset: number };

class ReadingViewport implements ConversationViewportPort {
	readonly #commands: string[] = [];
	readonly #shownRows: () => readonly ChatDisplayRow[];
	readonly #container: HTMLDivElement;
	#place: ReadingPlace = { kind: 'offset', px: 0 };

	constructor(shownRows: () => readonly ChatDisplayRow[], container: HTMLDivElement) {
		this.#shownRows = shownRows;
		this.#container = container;
	}

	get commands(): readonly string[] {
		return this.#commands;
	}

	readingPosition(): ReadingPosition {
		const scrollTop = this.#scrollTop();
		const rows = this.#shownRows();
		const bottomIndex = Math.min(
			rows.length - 1,
			Math.floor((scrollTop + this.#container.clientHeight - 1) / ROW_HEIGHT_PX),
		);
		return {
			top: this.#ordinalAt(Math.floor(scrollTop / ROW_HEIGHT_PX)),
			bottom: this.#ordinalAt(bottomIndex),
			atEnd: this.isAtEnd(),
		};
	}

	captureReadingTarget(
		transcriptViewId: string,
		pinned: boolean,
	): ConversationPanelRestoreTarget | null {
		if (pinned) return { kind: 'end' };
		const topIndex = Math.floor(this.#scrollTop() / ROW_HEIGHT_PX);
		const ordinal = this.#ordinalAt(topIndex);
		if (ordinal === null) return null;
		return {
			kind: 'row',
			transcriptViewId,
			ordinal,
			viewportOffset: topIndex * ROW_HEIGHT_PX - this.#scrollTop(),
		};
	}

	isReady(): boolean {
		return true;
	}

	isAtEnd(threshold = 0): boolean {
		return this.#contentHeight() - this.#container.clientHeight - this.#scrollTop() <= threshold;
	}

	ownsScrollPosition(): boolean {
		return false;
	}

	viewportPosition(): ConversationViewportPosition {
		const scrollTop = this.#scrollTop();
		return {
			logicalOffset: scrollTop,
			distanceFromStart: scrollTop,
			leadingContentReachable: true,
		};
	}

	scrollToStart(): void {
		this.#commands.push('start');
		this.#place = { kind: 'offset', px: 0 };
	}

	scrollToEnd(): void {
		this.#commands.push('end');
		this.#place = { kind: 'live-end' };
	}

	restoreInitialEnd(): void {
		this.scrollToEnd();
	}

	scrollBy(delta: number): void {
		this.#place = this.#placeAt(this.#clamp(this.#scrollTop() + delta));
	}

	async waitForLayout(): Promise<ConversationLayoutWaitResult> {
		return 'settled';
	}

	async measureViewportFill(): Promise<ConversationViewportFillResult> {
		return this.readViewportFill();
	}

	readViewportFill(): ConversationViewportFillResult {
		return this.#contentHeight() <= this.#container.clientHeight ? 'underfilled' : 'overflow';
	}

	onNextMeasurement(): () => void {
		return () => {};
	}

	async restoreHiddenReadingPosition(): Promise<HiddenReadingRestoreResult> {
		return 'restored';
	}

	cancelPendingLayoutMutation(): void {}

	cancelForUserIntent(): ConversationViewportIntentCancellationResult {
		return 'cancelled';
	}

	setNativeScrollActivity(): void {}

	async scrollToTarget(
		target: ConversationViewportTarget,
		options: { align?: 'center' | 'start' | 'end'; viewportOffset?: number } = {},
	): Promise<ConversationViewportTargetResult> {
		const rows = this.#shownRows();
		const index = rows.findIndex((row) => row.id === target.id);
		const label = `${target.kind} ${target.id}`;
		if (index === -1) {
			this.#commands.push(`${label} missing`);
			return 'target-missing';
		}
		this.#commands.push(
			options.viewportOffset === undefined
				? `${label} ${options.align ?? 'center'}`
				: `${label} at ${options.viewportOffset}px`,
		);
		this.#place = this.#placeAt(
			this.#clamp((this.#rowTop(target.id) ?? 0) - this.#readingOffset(options)),
		);
		return 'completed';
	}

	#readingOffset(options: { align?: 'center' | 'start' | 'end'; viewportOffset?: number }): number {
		if (options.viewportOffset !== undefined) return options.viewportOffset;
		const height = this.#container.clientHeight;
		if (options.align === 'start') return 0;
		if (options.align === 'end') return height - ROW_HEIGHT_PX;
		return (height - ROW_HEIGHT_PX) / 2;
	}

	#contentHeight(): number {
		return this.#shownRows().length * ROW_HEIGHT_PX;
	}

	#scrollTop(): number {
		if (this.#place.kind === 'live-end') return this.#clamp(Number.MAX_SAFE_INTEGER);
		const wanted =
			this.#place.kind === 'offset'
				? this.#place.px
				: (this.#rowTop(this.#place.id) ?? 0) - this.#place.offset;
		const scrollTop = this.#clamp(wanted);
		this.#place = this.#placeAt(scrollTop);
		return scrollTop;
	}

	#placeAt(scrollTop: number): ReadingPlace {
		const index = Math.floor(scrollTop / ROW_HEIGHT_PX);
		const row = this.#shownRows()[index];
		return row === undefined
			? { kind: 'offset', px: scrollTop }
			: { kind: 'row', id: row.id, offset: index * ROW_HEIGHT_PX - scrollTop };
	}

	#rowTop(id: string): number | null {
		const index = this.#shownRows().findIndex((row) => row.id === id);
		return index === -1 ? null : index * ROW_HEIGHT_PX;
	}

	#clamp(px: number): number {
		return Math.max(0, Math.min(px, this.#contentHeight() - this.#container.clientHeight));
	}

	#ordinalAt(index: number): number | null {
		const row = this.#shownRows()[index];
		return row?.kind === 'message' && row.ordinal !== undefined ? row.ordinal : null;
	}
}

class ReadingPresentation implements ConversationPanelPresentationPort {
	constructor(
		private readonly container: HTMLDivElement,
		private readonly viewport: ReadingViewport,
		private readonly panel: ConversationPanelRegistration,
	) {}

	getScrollContainer(): HTMLDivElement {
		return this.container;
	}

	getViewport(): ConversationViewportPort {
		return this.viewport;
	}

	getQueueContainer(): undefined {
		return undefined;
	}

	captureRestoreTarget(): ConversationPanelRestoreTarget | null {
		return this.viewport.captureReadingTarget(
			this.panel.transcript.transcriptViewId,
			this.panel.scroll.isPinnedToBottom,
		);
	}

	prepareForHide(): void {}

	closeTransients(): void {}
}

export class OpenChat {
	#initialRestoreSettled = false;

	constructor(
		readonly chatId: string,
		readonly panel: ConversationPanelRegistration,
		readonly viewport: ReadingViewport,
	) {}

	get transcript(): ActiveTranscriptState {
		return this.panel.transcript;
	}

	get scroll(): ConversationScrollController {
		return this.panel.scroll;
	}

	shownOrdinals(): number[] {
		return shownOrdinalsOf(this.transcript);
	}

	loadedOrdinals(): number[] {
		return this.transcript.entries.map((entry) => entry.ordinal);
	}

	readingPosition(): ReadingPosition {
		return this.viewport.readingPosition();
	}

	scrollCommands(): readonly string[] {
		return [...this.viewport.commands];
	}

	scrollUpBy(rows: number): void {
		this.scroll.noteUserScrollIntent('earlier');
		this.viewport.scrollBy(-rows * ROW_HEIGHT_PX);
		this.scroll.handleScroll();
	}

	applyInitialRestore(): void {
		if (this.#initialRestoreSettled || this.transcript.isLoadingMessages) return;
		this.#initialRestoreSettled = true;
		this.scroll.reconcilePinnedProjection();
		this.scroll.reconcileInitialBottomRestore(true);
		this.panel.completeInitialBottomRestore();
	}
}

export function shownOrdinalsOf(transcript: ActiveTranscriptState): number[] {
	return transcript.visibleRows.flatMap((row) =>
		row.kind === 'message' && row.ordinal !== undefined ? [row.ordinal] : [],
	);
}

export class TranscriptPagingHarness {
	readonly server = new SyntheticTranscriptServer();
	readonly cache = new ChatTranscriptCache({ limit: INITIAL_VISIBLE_MESSAGES });
	readonly overlays = new ConversationTranscriptOverlayStore();
	readonly registry: ConversationPanelRegistry;
	readonly #shown: OpenChat[] = [];
	readonly #standalone: ActiveTranscriptState[] = [];

	constructor(readonly mode: PagingMode) {
		if (mode !== 'combined' && mode !== 'uncombined') {
			throw new Error(`Unknown paging mode: ${String(mode)}`);
		}
		this.server.serve();
		const lifecycle = new ConversationLifecycleState();
		this.registry = new ConversationPanelRegistry({
			cache: this.cache,
			lifecycle: {
				forChat: () => lifecycle,
				remove: () => {},
			} satisfies Pick<ConversationLifecycleRegistry, 'forChat' | 'remove'>,
			overlays: this.overlays,
			getComposerAnchorSurfaceId: () => null,
			getSelectedChatId: () => null,
			retainInactiveWindows: () => mode === 'combined',
			combineMessages: mode === 'combined',
		});
	}

	get #mounted(): OpenChat[] {
		return this.#shown.filter((open) =>
			this.registry.panelsForChat(open.chatId).includes(open.panel),
		);
	}

	show(chatId: string, options: { viewportHeightPx?: number } = {}): OpenChat {
		this.#publish([
			{
				surfaceId: MAIN_SURFACE,
				chatId,
				presentation: MAIN_WINDOW,
				windowId: MAIN_WINDOW,
				snapshotAdmission: 'admitted',
			},
		]);
		const panel = this.registry.panel(MAIN_SURFACE);
		if (!panel || panel.chatId !== chatId) throw new Error(`Synthetic chat ${chatId} is not shown`);
		return (
			this.#mounted.find((open) => open.panel === panel) ??
			this.#attach(panel, options.viewportHeightPx)
		);
	}

	hide(): void {
		this.#publish([]);
	}

	standalone(): ActiveTranscriptState {
		const transcript = new ActiveTranscriptState(this.cache, null, {
			combineMessages: this.mode === 'combined',
		});
		this.#standalone.push(transcript);
		return transcript;
	}

	#publish(visible: readonly ConversationPanelDescriptor[]): void {
		this.registry.prepareForReconcile(visible);
		this.registry.reconcile(visible);
	}

	#attach(panel: ConversationPanelRegistration, viewportHeightPx: number | undefined): OpenChat {
		const heightPx = viewportHeightPx ?? DEFAULT_VIEWPORT_HEIGHT_PX;
		const container = document.createElement('div');
		Object.defineProperty(container, 'clientHeight', { configurable: true, get: () => heightPx });
		const viewport = new ReadingViewport(() => panel.transcript.visibleRows, container);
		panel.attachPresentation(new ReadingPresentation(container, viewport, panel));
		const open = new OpenChat(panel.chatId, panel, viewport);
		this.#shown.push(open);
		return open;
	}

	async settle(): Promise<void> {
		await this.server.whenQuiet();
		for (const open of this.#mounted) {
			open.scroll.wakeCoverage();
			open.applyInitialRestore();
		}
		await this.server.whenQuiet();
	}

	async flush(): Promise<void> {
		for (let turn = 0; turn < QUIET_TURNS; turn += 1) {
			await new Promise<void>((resolve) => setTimeout(resolve, 0));
		}
	}

	async arrive(chatId: string, rows: readonly (ChatMessage | null)[]): Promise<void> {
		const chat = this.server.chat(chatId);
		const messages = this.server.append(chatId, rows);
		this.registry.applyCommittedBatch({
			chatId,
			transcriptViewId: chat.transcriptViewId,
			messages,
			firstOrdinal: messages[0]?.ordinal ?? 0,
			lastOrdinal: messages.at(-1)?.ordinal ?? 0,
			resendCandidates: [],
			noticeRevision: this.registry.noticeRevisionFor(chatId),
		});
		await this.settle();
	}

	dispose(): void {
		this.registry.destroy();
		for (const transcript of this.#standalone) transcript.clearMessages();
		this.cache.flush();
	}
}

export function pagingTestSetup(): (mode: PagingMode) => TranscriptPagingHarness {
	const harnesses: TranscriptPagingHarness[] = [];
	beforeEach(() => {
		localStorage.clear();
		vi.resetAllMocks();
	});
	afterEach(() => {
		for (const harness of harnesses.splice(0)) harness.dispose();
		vi.restoreAllMocks();
	});
	return (mode) => {
		const harness = new TranscriptPagingHarness(mode);
		harnesses.push(harness);
		return harness;
	};
}
