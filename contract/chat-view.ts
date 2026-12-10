import { ErrorMessage, parseChatMessage } from './chat-types';
import type { ChatMessage } from './chat-types';

export const CHAT_MESSAGES_MAX_LIMIT = 200;
export const CHAT_MESSAGES_DEFAULT_LIMIT = 50;

export type TranscriptReadPurpose = 'activation';

export interface TranscriptMessage {
  readonly ordinal: number;
  readonly message: ChatMessage;
}

export interface ResendCandidate {
  readonly ordinal: number;
  readonly content: string;
  readonly attachmentNames: readonly string[];
}

export interface TranscriptPage {
  readonly transcriptViewId: string;
  readonly messages: TranscriptMessage[];
  readonly lastOrdinal: number;
  readonly pageOldestOrdinal: number;
  readonly pageNewestOrdinal: number;
  readonly nextBeforeOrdinal: number | null;
  readonly hasMore: boolean;
}

export type TranscriptPageRelations = Pick<
  TranscriptPage,
  | 'messages'
  | 'lastOrdinal'
  | 'pageOldestOrdinal'
  | 'pageNewestOrdinal'
  | 'nextBeforeOrdinal'
  | 'hasMore'
>;

export function isRelationallyValidTranscriptPage(page: TranscriptPageRelations): boolean {
  if (
    !Number.isSafeInteger(page.lastOrdinal)
    || page.lastOrdinal < 0
    || !Number.isSafeInteger(page.pageOldestOrdinal)
    || page.pageOldestOrdinal < 0
    || !Number.isSafeInteger(page.pageNewestOrdinal)
    || page.pageNewestOrdinal < 0
    || page.pageOldestOrdinal > page.pageNewestOrdinal
    || page.pageNewestOrdinal > page.lastOrdinal
    || (
      page.nextBeforeOrdinal !== null
      && (
        !Number.isSafeInteger(page.nextBeforeOrdinal)
        || page.nextBeforeOrdinal <= 1
        || page.nextBeforeOrdinal > page.pageNewestOrdinal
      )
    )
    || typeof page.hasMore !== 'boolean'
    || page.hasMore !== (page.nextBeforeOrdinal !== null)
  ) return false;

  if (page.messages.length === 0) {
    return page.pageOldestOrdinal === 0;
  }
  if (
    page.pageOldestOrdinal === 0
    || page.messages[0]?.ordinal !== page.pageOldestOrdinal
    || (
      page.nextBeforeOrdinal !== null
      && page.nextBeforeOrdinal > page.pageOldestOrdinal
    )
  ) return false;

  let previousOrdinal = 0;
  for (const entry of page.messages) {
    if (
      !Number.isSafeInteger(entry.ordinal)
      || entry.ordinal <= previousOrdinal
      || entry.ordinal < page.pageOldestOrdinal
      || entry.ordinal > page.pageNewestOrdinal
    ) return false;
    previousOrdinal = entry.ordinal;
  }
  return true;
}

export function isRelationallyValidBoundedTranscriptPage(
  page: TranscriptPageRelations,
  limit: number,
): boolean {
  if (!Number.isSafeInteger(limit) || limit <= 0 || !isRelationallyValidTranscriptPage(page)) {
    return false;
  }
  const rawContinuation = page.pageNewestOrdinal - limit + 1;
  const expectedNextBeforeOrdinal = rawContinuation > 1 ? rawContinuation : null;
  return page.nextBeforeOrdinal === expectedNextBeforeOrdinal;
}

export function isRelationallyValidNewestTranscriptPage(
  page: TranscriptPageRelations,
): boolean {
  return page.pageNewestOrdinal === page.lastOrdinal
    && isRelationallyValidTranscriptPage(page);
}

export const CARRYOVER_NOT_IMPORTED = 'CARRYOVER_NOT_IMPORTED';

export type ChatHistoryState =
  | { readonly kind: 'complete' }
  | {
      readonly kind: 'degraded';
      readonly errorCode: string;
      readonly retryable: boolean;
      readonly message?: string;
    };

export interface CompleteChatHistoryResponse extends TranscriptPage {
  readonly historyState: Extract<ChatHistoryState, { readonly kind: 'complete' }>;
  readonly chatId: string;
  readonly resendCandidates: ResendCandidate[];
  readonly limit: number;
}

export interface UnavailableChatHistoryResponse {
  readonly historyState: Exclude<ChatHistoryState, { readonly kind: 'complete' }>;
  readonly chatId: string;
  readonly messages: readonly [];
  readonly transcriptViewId?: never;
  readonly lastOrdinal?: never;
  readonly pageOldestOrdinal?: never;
  readonly pageNewestOrdinal?: never;
  readonly nextBeforeOrdinal?: never;
  readonly hasMore?: never;
  readonly limit?: never;
}

export type ChatHistoryResponse =
  | CompleteChatHistoryResponse
  | UnavailableChatHistoryResponse;

export type ChatMessagesRequest = {
  readonly chatId: string;
  readonly limit?: number;
} & (
  | {
      readonly beforeOrdinal?: undefined;
      readonly transcriptViewId?: string;
      readonly purpose?: TranscriptReadPurpose;
    }
  | {
      readonly beforeOrdinal: number;
      readonly transcriptViewId: string;
      readonly purpose?: never;
    }
);

export function parseChatHistoryResponse(
  request: ChatMessagesRequest,
  value: unknown,
): ChatHistoryResponse {
  const response = asRecord(value);
  const historyState = parseChatHistoryState(response.historyState);
  if (historyState === null) invalidHistoryPage('historyState');
  const chatId = requiredString(response.chatId, 'chatId');
  if (chatId !== request.chatId) invalidHistoryPage('chatId does not match request');
  if (historyState.kind !== 'complete') {
    if (!Array.isArray(response.messages) || response.messages.length !== 0) {
      invalidHistoryPage('unavailable messages');
    }
    for (const field of [
      'transcriptViewId',
      'lastOrdinal',
      'pageOldestOrdinal',
      'pageNewestOrdinal',
      'nextBeforeOrdinal',
      'hasMore',
      'limit',
    ] as const) {
      if (response[field] !== undefined) invalidHistoryPage(`unavailable ${field}`);
    }
    return { historyState, chatId, messages: [] };
  }

  const messages = parseTranscriptMessages(response.messages);
  if (messages === null) invalidHistoryPage('messages');
  const resendCandidates = parseResendCandidates(response.resendCandidates);
  if (resendCandidates === null) invalidHistoryPage('resendCandidates');
  if (typeof response.hasMore !== 'boolean') invalidHistoryPage('hasMore');
  const page: CompleteChatHistoryResponse = {
    historyState,
    chatId,
    messages,
    resendCandidates,
    transcriptViewId: requiredString(response.transcriptViewId, 'transcriptViewId'),
    lastOrdinal: requiredNonNegativeInteger(response.lastOrdinal, 'lastOrdinal'),
    pageOldestOrdinal: requiredNonNegativeInteger(
      response.pageOldestOrdinal,
      'pageOldestOrdinal',
    ),
    pageNewestOrdinal: requiredNonNegativeInteger(
      response.pageNewestOrdinal,
      'pageNewestOrdinal',
    ),
    nextBeforeOrdinal: requiredNullablePositiveInteger(
      response.nextBeforeOrdinal,
      'nextBeforeOrdinal',
    ),
    hasMore: response.hasMore,
    limit: requiredPositiveInteger(response.limit, 'limit'),
  };
  validateChatHistoryPage(request, page);
  return page;
}

function validateChatHistoryPage(
  request: ChatMessagesRequest,
  page: CompleteChatHistoryResponse,
): void {
  const expectedLimit = Math.min(
    request.limit ?? CHAT_MESSAGES_DEFAULT_LIMIT,
    CHAT_MESSAGES_MAX_LIMIT,
  );
  if (page.limit !== expectedLimit) invalidHistoryPage('limit does not match request');
  if (
    request.transcriptViewId !== undefined
    && page.transcriptViewId !== request.transcriptViewId
  ) invalidHistoryPage('transcriptViewId does not match request');
  const effectiveBefore = Math.min(
    request.beforeOrdinal ?? page.lastOrdinal + 1,
    page.lastOrdinal + 1,
  );
  if (page.pageNewestOrdinal !== effectiveBefore - 1) {
    invalidHistoryPage('pageNewestOrdinal does not match the effective request boundary');
  }
  if (page.messages.length > page.limit) invalidHistoryPage('messages exceed limit');
  if (!isRelationallyValidTranscriptPage(page)) invalidHistoryPage('ordinal relations');
  if (!isRelationallyValidBoundedTranscriptPage(page, page.limit)) {
    invalidHistoryPage('raw continuation');
  }
}

function requiredString(value: unknown, field: string): string {
  if (typeof value !== 'string' || value.trim().length === 0) invalidHistoryPage(field);
  return value;
}

function requiredNonNegativeInteger(value: unknown, field: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    invalidHistoryPage(field);
  }
  return value;
}

function requiredPositiveInteger(value: unknown, field: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value <= 0) {
    invalidHistoryPage(field);
  }
  return value;
}

function requiredNullablePositiveInteger(value: unknown, field: string): number | null {
  return value === null ? null : requiredPositiveInteger(value, field);
}

function invalidHistoryPage(reason: string): never {
  throw new Error(`Invalid chat messages page: ${reason}`);
}

export function isUnavailableChatHistoryResponse(
  response: ChatHistoryResponse,
): response is UnavailableChatHistoryResponse {
  return response.historyState.kind !== 'complete';
}

const HISTORY_ERROR_CODE_PATTERN = /^[A-Z][A-Z0-9_]{0,63}$/;

export function parseChatHistoryState(value: unknown): ChatHistoryState | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const raw = value as Record<string, unknown>;
  if (raw.kind === 'complete' && Object.keys(raw).length === 1) return { kind: 'complete' };
  const hasMessage = 'message' in raw;
  if (
    raw.kind === 'degraded'
    && typeof raw.errorCode === 'string'
    && HISTORY_ERROR_CODE_PATTERN.test(raw.errorCode)
    && typeof raw.retryable === 'boolean'
    && (!hasMessage || typeof raw.message === 'string')
    && Object.keys(raw).length === (hasMessage ? 4 : 3)
  ) {
    return {
      kind: 'degraded',
      errorCode: raw.errorCode,
      retryable: raw.retryable,
      ...(typeof raw.message === 'string' ? { message: raw.message } : {}),
    };
  }
  return null;
}

export interface TranscriptAppend {
  readonly transcriptViewId: string;
  readonly firstOrdinal: number;
  readonly lastOrdinal: number;
  readonly messages: TranscriptMessage[];
}

export interface TranscriptReplayResult extends TranscriptAppend {
  readonly nextAfterOrdinal: number;
  readonly throughOrdinal: number;
  readonly hasMore: boolean;
}

export type TranscriptApplyStatus = 'applied' | 'gap-detected';

export interface TranscriptApplyResult {
  messages: TranscriptMessage[];
  changed: boolean;
  lastOrdinal: number;
  status: TranscriptApplyStatus;
  expectedOrdinal?: number;
  receivedOrdinal?: number;
}

function isPositiveInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value > 0;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : {};
}

export function parseTranscriptMessage(data: unknown): TranscriptMessage | null {
  if (!data || typeof data !== 'object' || Array.isArray(data)) return null;
  const raw = data as Record<string, unknown>;
  if (!isPositiveInt(raw.ordinal)) return null;
  const rawMessage = asRecord(raw.message);
  const message = parseChatMessage(rawMessage)
    ?? new ErrorMessage(
      typeof rawMessage.timestamp === 'string' ? rawMessage.timestamp : '',
      'This message type is not supported by this app version. Reload to update.',
    );
  return { ordinal: raw.ordinal, message };
}

export function parseTranscriptMessages(data: unknown): TranscriptMessage[] | null {
  if (!Array.isArray(data)) return null;
  const messages: TranscriptMessage[] = [];
  let previousOrdinal = 0;
  for (const item of data) {
    const parsed = parseTranscriptMessage(item);
    if (!parsed || parsed.ordinal <= previousOrdinal) return null;
    messages.push(parsed);
    previousOrdinal = parsed.ordinal;
  }
  return messages;
}

export function parseResendCandidates(data: unknown): ResendCandidate[] | null {
  if (!Array.isArray(data)) return null;
  const candidates: ResendCandidate[] = [];
  let previousOrdinal = 0;
  for (const value of data) {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
    const raw = value as Record<string, unknown>;
    if (!isPositiveInt(raw.ordinal) || raw.ordinal <= previousOrdinal) return null;
    if (typeof raw.content !== 'string' || !Array.isArray(raw.attachmentNames)) return null;
    if (!raw.attachmentNames.every((name) => typeof name === 'string')) return null;
    candidates.push({
      ordinal: raw.ordinal,
      content: raw.content,
      attachmentNames: raw.attachmentNames as string[],
    });
    previousOrdinal = raw.ordinal;
  }
  return candidates;
}

export function applyTranscriptAppend(
  current: TranscriptMessage[],
  append: Pick<TranscriptAppend, 'firstOrdinal' | 'lastOrdinal' | 'messages'>,
  currentLastOrdinal: number,
): TranscriptApplyResult {
  let previousMessageOrdinal = 0;
  const invalidMessageOrdinal = append.messages.some((entry) => {
    const invalid = !isPositiveInt(entry.ordinal)
      || entry.ordinal <= previousMessageOrdinal
      || entry.ordinal < append.firstOrdinal
      || entry.ordinal > append.lastOrdinal;
    previousMessageOrdinal = entry.ordinal;
    return invalid;
  });
  if (
    !isPositiveInt(append.firstOrdinal)
    || !Number.isSafeInteger(append.lastOrdinal)
    || append.lastOrdinal < 0
    || append.lastOrdinal < append.firstOrdinal - 1
    || (append.lastOrdinal < append.firstOrdinal && append.messages.length > 0)
    || invalidMessageOrdinal
  ) {
    return {
      messages: current,
      changed: false,
      lastOrdinal: currentLastOrdinal,
      status: 'gap-detected',
      expectedOrdinal: currentLastOrdinal + 1,
      receivedOrdinal: append.firstOrdinal,
    };
  }
  if (append.lastOrdinal < append.firstOrdinal) {
    return { messages: current, changed: false, lastOrdinal: currentLastOrdinal, status: 'applied' };
  }
  if (append.lastOrdinal <= currentLastOrdinal) {
    return { messages: current, changed: false, lastOrdinal: currentLastOrdinal, status: 'applied' };
  }
  if (append.firstOrdinal > currentLastOrdinal + 1) {
    return {
      messages: current,
      changed: false,
      lastOrdinal: currentLastOrdinal,
      status: 'gap-detected',
      expectedOrdinal: currentLastOrdinal + 1,
      receivedOrdinal: append.firstOrdinal,
    };
  }
  const incoming = append.messages.filter((entry) => entry.ordinal > currentLastOrdinal);
  return {
    messages: incoming.length === 0 ? current : [...current, ...incoming],
    changed: incoming.length > 0,
    lastOrdinal: append.lastOrdinal,
    status: 'applied',
  };
}
