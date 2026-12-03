import type {
  ChatSearchIndexStatus,
  ChatSearchFailedChat,
  ChatSearchPage,
  ChatSearchQueryV1,
  ChatSearchResult,
  ChatSearchResultMode,
  TranscriptSearchAllowedChat,
} from '@garcon/contract/chat-search';
import {
  CHAT_SEARCH_MAX_COMPILED_QUERY_BYTES,
  CHAT_SEARCH_MAX_OFFSET,
  CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS,
  CHAT_SEARCH_MAX_PAGE_SIZE,
  CHAT_SEARCH_MAX_PREFIX_SIZE,
  CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS,
  CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT,
  CHAT_SEARCH_MAX_TERMS,
  CHAT_SEARCH_MAX_WORDS,
  CHAT_SEARCH_MIN_PREFIX_CHARS,
} from '@garcon/contract/chat-search';
import type { HistoricalSearchMessageRow } from './rows.js';
import {
  SEARCH_INGEST_ROW_MAX_BYTES,
  SEARCH_TIMESTAMP_MAX_BYTES,
  type SearchChatState,
  type SearchStatusCounts,
} from './schema.js';

export const MAX_ROWS_PER_FRAME = 250;
export const MAX_FRAME_BYTES = 8 * 1024 * 1024;
export const MAX_ALLOWLIST_PER_FRAME = 2_000;

export type TranscriptSearchOrder = 'relevance' | 'allowlist';

interface RequestBase {
  readonly requestId: number;
  readonly lifecycleEpoch: string;
}

export type IndexerRequest =
  | (RequestBase & { readonly type: 'open'; readonly dbPath: string })
  | (RequestBase & { readonly type: 'chat-states' })
  | (RequestBase & {
      readonly type: 'sync-begin';
      readonly mode: 'replace' | 'append';
      readonly chatId: string;
      readonly transcriptViewId: string;
      readonly expectedAfterOrdinal: number;
      readonly targetThrough: number;
    })
  | (RequestBase & { readonly type: 'sync-cleanup' })
  | (RequestBase & {
      readonly type: 'sync-rows';
      readonly frameIndex: number;
      readonly rows: readonly HistoricalSearchMessageRow[];
      readonly advanceTo: number;
    })
  | (RequestBase & { readonly type: 'sync-finish' })
  | (RequestBase & {
      readonly type: 'mark-failed';
      readonly chatId: string;
      readonly transcriptViewId: string;
      readonly errorCode: string;
    })
  | (RequestBase & { readonly type: 'delete-chat'; readonly chatId: string })
  | (RequestBase & { readonly type: 'maintenance' })
  | (RequestBase & { readonly type: 'status-snapshot' })
  | (RequestBase & { readonly type: 'checkpoint' })
  | (RequestBase & { readonly type: 'close' });

export type IndexerEvent =
  | (RequestBase & { readonly type: 'opened'; readonly recreated: boolean })
  | (RequestBase & {
      readonly type: 'chat-states-result';
      readonly states: readonly SearchChatState[];
    })
  | (RequestBase & {
      readonly type: 'sync-accepted';
      readonly indexedThrough: number;
      readonly current: boolean;
      readonly staleRows: boolean;
    })
  | (RequestBase & {
      readonly type: 'cleanup-progress';
      readonly deletedRows: number;
      readonly remaining: boolean;
    })
  | (RequestBase & {
      readonly type: 'sync-progress';
      readonly frameIndex: number;
      readonly indexedThrough: number;
    })
  | (RequestBase & { readonly type: 'sync-complete'; readonly state: SearchChatState })
  | (RequestBase & { readonly type: 'delete-progress'; readonly deletedRows: number })
  | (RequestBase & { readonly type: 'status-result'; readonly counts: SearchStatusCounts })
  | (RequestBase & { readonly type: 'checkpoint-complete'; readonly busy: number })
  | (RequestBase & { readonly type: 'ack' | 'closed' })
  | (RequestBase & { readonly type: 'error'; readonly code: string; readonly retryable: boolean });

export type ReaderRequest =
  | (RequestBase & { readonly type: 'open'; readonly dbPath: string })
  | (RequestBase & {
      readonly type: 'search-start';
      readonly query: ChatSearchQueryV1;
      readonly order: TranscriptSearchOrder;
      readonly mode: ChatSearchResultMode;
      readonly offset: number;
      readonly limit: number;
      readonly snippetLimit: number;
    })
  | (RequestBase & {
      readonly type: 'search-allowlist-chunk';
      readonly chunkIndex: number;
      readonly allowedChats: readonly TranscriptSearchAllowedChat[];
      readonly done: boolean;
    })
  | (RequestBase & { readonly type: 'close' });

export type ReaderEvent =
  | (RequestBase & { readonly type: 'opened' | 'closed' })
  | (RequestBase & {
      readonly type: 'search-result';
      readonly mode: ChatSearchResultMode;
      readonly snippetLimit: number;
      readonly results: readonly ChatSearchResult[];
      readonly page: ChatSearchPage;
      readonly index: ChatSearchIndexStatus;
    })
  | (RequestBase & { readonly type: 'error'; readonly code: string; readonly retryable: boolean });

type UnknownRecord = Record<string, unknown>;

const BASE_KEYS = ['lifecycleEpoch', 'requestId', 'type'] as const;

function record(value: unknown): UnknownRecord | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? value as UnknownRecord
    : null;
}

function exactKeys(candidate: UnknownRecord, ...keys: readonly string[]): boolean {
  const expected = new Set([...BASE_KEYS, ...keys]);
  return Object.keys(candidate).length === expected.size
    && Object.keys(candidate).every((key) => expected.has(key));
}

function requestBase(value: unknown): UnknownRecord | null {
  const candidate = record(value);
  return candidate
    && Number.isSafeInteger(candidate.requestId)
    && Number(candidate.requestId) > 0
    && typeof candidate.lifecycleEpoch === 'string'
    && candidate.lifecycleEpoch.length > 0
    && typeof candidate.type === 'string'
    ? candidate
    : null;
}

function boundedIdentifier(value: unknown): value is string {
  return typeof value === 'string'
    && value.length > 0
    && Buffer.byteLength(value, 'utf8') <= 256;
}

function nonNegativeInteger(value: unknown): value is number {
  return Number.isSafeInteger(value) && Number(value) >= 0;
}

function positiveInteger(value: unknown): value is number {
  return Number.isSafeInteger(value) && Number(value) > 0;
}

function failureCode(value: unknown): value is string {
  return typeof value === 'string' && /^[A-Z][A-Z0-9_]{0,63}$/.test(value);
}

function jsonBytesWithin(value: unknown, maximum: number): boolean {
  try {
    return Buffer.byteLength(JSON.stringify(value)) <= maximum;
  } catch {
    return false;
  }
}

function searchRow(value: unknown): value is HistoricalSearchMessageRow {
  const row = record(value);
  return Boolean(row)
    && Object.keys(row!).length === 4
    && ['ordinal', 'role', 'timestamp', 'body'].every((key) => Object.hasOwn(row!, key))
    && positiveInteger(row!.ordinal)
    && ['user', 'assistant', 'tool', 'system'].includes(String(row!.role))
    && (row!.timestamp === null || (
      typeof row!.timestamp === 'string'
      && Buffer.byteLength(row!.timestamp, 'utf8') <= SEARCH_TIMESTAMP_MAX_BYTES
    ))
    && typeof row!.body === 'string';
}

function searchRowsValid(value: unknown): value is HistoricalSearchMessageRow[] {
  return Array.isArray(value) && value.every(searchRow);
}

function chatStateValid(value: unknown): value is SearchChatState {
  const candidate = record(value);
  if (!candidate
      || Object.keys(candidate).length !== 6
      || !['chatId', 'transcriptViewId', 'status', 'indexedThrough', 'targetThrough', 'lastErrorCode']
        .every((key) => Object.hasOwn(candidate, key))
      || !boundedIdentifier(candidate.chatId)
      || !boundedIdentifier(candidate.transcriptViewId)
      || !['pending', 'indexed', 'failed'].includes(String(candidate.status))
      || !nonNegativeInteger(candidate.indexedThrough)
      || !nonNegativeInteger(candidate.targetThrough)
      || (candidate.lastErrorCode !== null && !failureCode(candidate.lastErrorCode))) {
    return false;
  }
  if (candidate.status === 'indexed') return candidate.indexedThrough === candidate.targetThrough;
  if (candidate.status === 'pending') return candidate.indexedThrough <= candidate.targetThrough;
  return true;
}

function statusCountsValid(value: unknown): value is SearchStatusCounts {
  const candidate = record(value);
  return Boolean(candidate)
    && Object.keys(candidate!).length === 4
    && ['indexed', 'pending', 'failed', 'backlogRows'].every(
      (key) => Object.hasOwn(candidate!, key) && nonNegativeInteger(candidate![key]),
    );
}

function syncRowsValid(candidate: UnknownRecord): boolean {
  return exactKeys(candidate, 'frameIndex', 'rows', 'advanceTo')
    && nonNegativeInteger(candidate.frameIndex)
    && searchRowsValid(candidate.rows)
    && candidate.rows.length <= MAX_ROWS_PER_FRAME
    && jsonBytesWithin(candidate.rows, MAX_FRAME_BYTES)
    && candidate.rows.every(
      (row) => Buffer.byteLength(row.body, 'utf8') <= SEARCH_INGEST_ROW_MAX_BYTES,
    )
    && positiveInteger(candidate.advanceTo);
}

function allowedChatsValid(value: unknown): value is TranscriptSearchAllowedChat[] {
  return Array.isArray(value) && value.every((entry) => {
    const candidate = record(entry);
    return Boolean(candidate)
      && Object.keys(candidate!).length === 3
      && ['chatId', 'transcriptViewId', 'throughOrdinal'].every(
        (key) => Object.hasOwn(candidate!, key),
      )
      && boundedIdentifier(candidate!.chatId)
      && boundedIdentifier(candidate!.transcriptViewId)
      && nonNegativeInteger(candidate!.throughOrdinal);
  });
}

function searchQuery(value: unknown): boolean {
  const candidate = record(value);
  if (!candidate
      || Object.keys(candidate).length !== 2
      || candidate.version !== 1
      || !Array.isArray(candidate.clauses)
      || candidate.clauses.length > CHAT_SEARCH_MAX_TERMS
      || !jsonBytesWithin(candidate, CHAT_SEARCH_MAX_COMPILED_QUERY_BYTES)) return false;
  let tokenCount = 0;
  for (const valueClause of candidate.clauses) {
    const clause = record(valueClause);
    if (!clause
        || Object.keys(clause).length !== (clause.kind === 'literal' ? 3 : 2)
        || (clause.kind !== 'phrase' && clause.kind !== 'all-words' && clause.kind !== 'literal')
        || (clause.kind === 'literal' && (typeof clause.text !== 'string' || !clause.text.trim()))
        || !Array.isArray(clause.tokens)
        || clause.tokens.length === 0) return false;
    tokenCount += clause.tokens.length;
    if (tokenCount > CHAT_SEARCH_MAX_WORDS) return false;
    for (const valueToken of clause.tokens) {
      const token = record(valueToken);
      if (!token
          || Object.keys(token).length !== 3
          || typeof token.text !== 'string'
          || typeof token.normalized !== 'string'
          || (token.match !== 'exact' && token.match !== 'prefix')
          || (clause.kind !== 'all-words' && token.match !== 'exact')
          || (token.match === 'prefix'
            && [...token.text].length < CHAT_SEARCH_MIN_PREFIX_CHARS)) return false;
    }
  }
  return true;
}

function indexStatus(value: unknown): value is ChatSearchIndexStatus {
  const candidate = record(value);
  if (!candidate
    || Object.keys(candidate).length !== 8
    || ![
      'indexedChatCount',
      'pendingChatCount',
      'failedChatCount',
      'unindexedChatCount',
      'unsupportedChatCount',
    ].every((key) => Object.hasOwn(candidate, key) && nonNegativeInteger(candidate[key]))
    || typeof candidate.resultsTruncated !== 'boolean'
    || !Array.isArray(candidate.failedChats)
    || candidate.failedChats.length > CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS
    || !nonNegativeInteger(candidate.failedChatsOmittedCount)) return false;
  const failures = candidate.failedChats as unknown[];
  return failures.every(failedChat)
    && new Set(failures.map((valueFailure) => (valueFailure as ChatSearchFailedChat).chatId)).size
      === failures.length
    && failures.length + Number(candidate.failedChatsOmittedCount)
      === Number(candidate.failedChatCount);
}

function failedChat(value: unknown): value is ChatSearchFailedChat {
  const candidate = record(value);
  return Boolean(candidate)
    && Object.keys(candidate!).length === 7
    && [
      'chatId',
      'transcriptViewId',
      'stage',
      'errorCode',
      'indexedThroughOrdinal',
      'targetThroughOrdinal',
      'recovery',
    ].every((key) => Object.hasOwn(candidate!, key))
    && typeof candidate!.chatId === 'string'
    && /^\d{16}$/u.test(candidate!.chatId)
    && (candidate!.transcriptViewId === null || boundedIdentifier(candidate!.transcriptViewId))
    && ['adoption', 'ledger', 'indexing'].includes(String(candidate!.stage))
    && failureCode(candidate!.errorCode)
    && (candidate!.indexedThroughOrdinal === null
      || nonNegativeInteger(candidate!.indexedThroughOrdinal))
    && (candidate!.targetThroughOrdinal === null
      || nonNegativeInteger(candidate!.targetThroughOrdinal))
    && !(typeof candidate!.indexedThroughOrdinal === 'number'
      && typeof candidate!.targetThroughOrdinal === 'number'
      && candidate!.indexedThroughOrdinal > candidate!.targetThroughOrdinal)
    && ['source-required', 'index-retry', 'unknown'].includes(String(candidate!.recovery));
}

function searchResult(value: unknown, snippetLimit: number): value is ChatSearchResult {
  const candidate = record(value);
  if (!candidate
      || Object.keys(candidate).length !== 5
      || !['chatId', 'transcriptViewId', 'score', 'matchedMessageCount', 'snippets']
        .every((key) => Object.hasOwn(candidate, key))
      || !boundedIdentifier(candidate.chatId)
      || !boundedIdentifier(candidate.transcriptViewId)
      || typeof candidate.score !== 'number'
      || !Number.isFinite(candidate.score)
      || !nonNegativeInteger(candidate.matchedMessageCount)
      || !Array.isArray(candidate.snippets)
      || candidate.snippets.length > snippetLimit) return false;
  return candidate.snippets.every((valueSnippet) => {
    const snippet = record(valueSnippet);
    return Boolean(snippet)
      && Object.keys(snippet!).length === 4
      && ['ordinal', 'role', 'timestamp', 'text'].every((key) => Object.hasOwn(snippet!, key))
      && positiveInteger(snippet!.ordinal)
      && ['user', 'assistant', 'tool', 'system'].includes(String(snippet!.role))
      && (snippet!.timestamp === null || (typeof snippet!.timestamp === 'string'
        && Buffer.byteLength(snippet!.timestamp, 'utf8') <= SEARCH_TIMESTAMP_MAX_BYTES))
      && typeof snippet!.text === 'string'
      && [...snippet!.text].length <= CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS;
  });
}

function searchPage(value: unknown, mode: ChatSearchResultMode): value is ChatSearchPage {
  const candidate = record(value);
  const maximumLimit = mode === 'prefix' ? CHAT_SEARCH_MAX_PREFIX_SIZE : CHAT_SEARCH_MAX_PAGE_SIZE;
  if (!candidate
      || Object.keys(candidate).length !== 5
      || !['offset', 'limit', 'total', 'hasMore', 'nextOffset']
        .every((key) => Object.hasOwn(candidate, key))
      || !nonNegativeInteger(candidate.offset)
      || Number(candidate.offset) > CHAT_SEARCH_MAX_OFFSET
      || !positiveInteger(candidate.limit)
      || Number(candidate.limit) > maximumLimit
      || !nonNegativeInteger(candidate.total)
      || typeof candidate.hasMore !== 'boolean'
      || (candidate.nextOffset !== null && !positiveInteger(candidate.nextOffset))) {
    return false;
  }
  if (mode === 'prefix' && Number(candidate.offset) !== 0) return false;
  if (candidate.hasMore !== (candidate.nextOffset !== null)) return false;
  if (candidate.nextOffset !== null) {
    return Number(candidate.nextOffset) > Number(candidate.offset)
      && Number(candidate.nextOffset) <= CHAT_SEARCH_MAX_OFFSET
      && Number(candidate.nextOffset) <= Number(candidate.offset) + Number(candidate.limit)
      && Number(candidate.nextOffset) <= Number(candidate.total);
  }
  return true;
}

export function workerRequestIdentity(
  value: unknown,
): { readonly requestId: number; readonly lifecycleEpoch: string } | null {
  const candidate = requestBase(value);
  return candidate
    ? { requestId: Number(candidate.requestId), lifecycleEpoch: String(candidate.lifecycleEpoch) }
    : null;
}

export function isIndexerRequest(value: unknown): value is IndexerRequest {
  const candidate = requestBase(value);
  if (!candidate) return false;
  switch (candidate.type) {
    case 'open':
      return exactKeys(candidate, 'dbPath')
        && typeof candidate.dbPath === 'string'
        && candidate.dbPath.length > 0;
    case 'chat-states':
    case 'sync-cleanup':
    case 'sync-finish':
    case 'maintenance':
    case 'status-snapshot':
    case 'checkpoint':
    case 'close':
      return exactKeys(candidate);
    case 'sync-begin':
      return exactKeys(
        candidate,
        'mode',
        'chatId',
        'transcriptViewId',
        'expectedAfterOrdinal',
        'targetThrough',
      )
        && (candidate.mode === 'replace' || candidate.mode === 'append')
        && boundedIdentifier(candidate.chatId)
        && boundedIdentifier(candidate.transcriptViewId)
        && nonNegativeInteger(candidate.expectedAfterOrdinal)
        && nonNegativeInteger(candidate.targetThrough)
        && candidate.targetThrough >= candidate.expectedAfterOrdinal;
    case 'sync-rows':
      return syncRowsValid(candidate);
    case 'mark-failed':
      return exactKeys(candidate, 'chatId', 'transcriptViewId', 'errorCode')
        && boundedIdentifier(candidate.chatId)
        && boundedIdentifier(candidate.transcriptViewId)
        && failureCode(candidate.errorCode);
    case 'delete-chat':
      return exactKeys(candidate, 'chatId') && boundedIdentifier(candidate.chatId);
    default:
      return false;
  }
}

export function isIndexerEvent(value: unknown): value is IndexerEvent {
  const candidate = requestBase(value);
  if (!candidate) return false;
  switch (candidate.type) {
    case 'opened':
      return exactKeys(candidate, 'recreated') && typeof candidate.recreated === 'boolean';
    case 'chat-states-result':
      return exactKeys(candidate, 'states')
        && Array.isArray(candidate.states)
        && candidate.states.every(chatStateValid)
        && jsonBytesWithin(candidate.states, MAX_FRAME_BYTES);
    case 'sync-accepted':
      return exactKeys(candidate, 'indexedThrough', 'current', 'staleRows')
        && nonNegativeInteger(candidate.indexedThrough)
        && typeof candidate.current === 'boolean'
        && typeof candidate.staleRows === 'boolean'
        && (!candidate.current || !candidate.staleRows);
    case 'cleanup-progress':
      return exactKeys(candidate, 'deletedRows', 'remaining')
        && nonNegativeInteger(candidate.deletedRows)
        && typeof candidate.remaining === 'boolean';
    case 'sync-progress':
      return exactKeys(candidate, 'frameIndex', 'indexedThrough')
        && nonNegativeInteger(candidate.frameIndex)
        && nonNegativeInteger(candidate.indexedThrough);
    case 'sync-complete':
      return exactKeys(candidate, 'state') && chatStateValid(candidate.state);
    case 'delete-progress':
      return exactKeys(candidate, 'deletedRows') && positiveInteger(candidate.deletedRows);
    case 'status-result':
      return exactKeys(candidate, 'counts') && statusCountsValid(candidate.counts);
    case 'checkpoint-complete':
      return exactKeys(candidate, 'busy')
        && nonNegativeInteger(candidate.busy)
        && candidate.busy <= 1;
    case 'ack':
    case 'closed':
      return exactKeys(candidate);
    case 'error':
      return exactKeys(candidate, 'code', 'retryable')
        && failureCode(candidate.code)
        && typeof candidate.retryable === 'boolean';
    default:
      return false;
  }
}

export function isReaderRequest(value: unknown): value is ReaderRequest {
  const candidate = requestBase(value);
  if (!candidate) return false;
  switch (candidate.type) {
    case 'open':
      return exactKeys(candidate, 'dbPath')
        && typeof candidate.dbPath === 'string'
        && candidate.dbPath.length > 0;
    case 'search-start':
      return exactKeys(candidate, 'query', 'order', 'mode', 'offset', 'limit', 'snippetLimit')
        && searchQuery(candidate.query)
        && (candidate.order === 'relevance' || candidate.order === 'allowlist')
        && (candidate.mode === 'page' || candidate.mode === 'prefix')
        && nonNegativeInteger(candidate.offset)
        && Number(candidate.offset) <= CHAT_SEARCH_MAX_OFFSET
        && positiveInteger(candidate.limit)
        && Number(candidate.limit) <= (candidate.mode === 'prefix'
          ? CHAT_SEARCH_MAX_PREFIX_SIZE
          : CHAT_SEARCH_MAX_PAGE_SIZE)
        && positiveInteger(candidate.snippetLimit)
        && Number(candidate.snippetLimit) <= CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT
        && (candidate.mode !== 'prefix'
          || (Number(candidate.offset) === 0 && Number(candidate.snippetLimit) === 1));
    case 'search-allowlist-chunk':
      return exactKeys(candidate, 'chunkIndex', 'allowedChats', 'done')
        && nonNegativeInteger(candidate.chunkIndex)
        && allowedChatsValid(candidate.allowedChats)
        && candidate.allowedChats.length <= MAX_ALLOWLIST_PER_FRAME
        && jsonBytesWithin(candidate.allowedChats, MAX_FRAME_BYTES)
        && typeof candidate.done === 'boolean';
    case 'close':
      return exactKeys(candidate);
    default:
      return false;
  }
}

export function isReaderEvent(value: unknown): value is ReaderEvent {
  const candidate = requestBase(value);
  if (!candidate) return false;
  switch (candidate.type) {
    case 'opened':
    case 'closed':
      return exactKeys(candidate);
    case 'error':
      return exactKeys(candidate, 'code', 'retryable')
        && failureCode(candidate.code)
        && typeof candidate.retryable === 'boolean';
    case 'search-result':
      if (!(exactKeys(candidate, 'mode', 'snippetLimit', 'results', 'page', 'index')
        && (candidate.mode === 'page' || candidate.mode === 'prefix')
        && positiveInteger(candidate.snippetLimit)
        && Number(candidate.snippetLimit) <= CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT
        && (candidate.mode !== 'prefix' || Number(candidate.snippetLimit) === 1)
        && Array.isArray(candidate.results)
        && candidate.results.length <= (candidate.mode === 'prefix'
          ? CHAT_SEARCH_MAX_PREFIX_SIZE
          : CHAT_SEARCH_MAX_PAGE_SIZE)
        && candidate.results.every((result) => searchResult(
          result,
          Number(candidate.snippetLimit),
        ))
        && searchPage(candidate.page, candidate.mode)
        && candidate.results.length <= candidate.page.limit
        && indexStatus(candidate.index)
        && jsonBytesWithin(candidate, MAX_FRAME_BYTES))) return false;
      if (candidate.page.hasMore) {
        return candidate.page.nextOffset === candidate.page.offset + candidate.results.length
          && candidate.page.nextOffset < candidate.page.total;
      }
      return candidate.page.nextOffset === null
        && (candidate.page.offset >= candidate.page.total
          ? candidate.results.length === 0
          : candidate.page.offset + candidate.results.length >= candidate.page.total);
    default:
      return false;
  }
}
