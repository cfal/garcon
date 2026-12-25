export type ChatSearchSnippetRole = 'user' | 'assistant' | 'tool' | 'system';

const CHAT_SEARCH_DEFAULT_PAGE_SIZE = 20;
const CHAT_SEARCH_MAX_PAGE_SIZE = 100;
const CHAT_SEARCH_MAX_PREFIX_SIZE = 500;
const CHAT_SEARCH_MAX_OFFSET = 9_999;
const CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT = 3;
const CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS = 20;
export const CHAT_SEARCH_SORT_VALUES = ['relevance', 'activity', 'created'] as const;
export const CHAT_SEARCH_RESULT_MODES = ['page', 'prefix'] as const;

export type ChatSearchSort = (typeof CHAT_SEARCH_SORT_VALUES)[number];
export type ChatSearchResultMode = (typeof CHAT_SEARCH_RESULT_MODES)[number];

export interface ChatSearchRequest {
  query: string;
  textTokens?: string[];
  chatIds?: string[];
  sort?: ChatSearchSort;
  mode?: ChatSearchResultMode;
  offset?: number;
  limit?: number;
  snippetLimit?: number;
}

interface ChatSearchSnippet {
  ordinal: number;
  role: ChatSearchSnippetRole;
  timestamp: string | null;
  text: string;
}

export interface ChatSearchNavigateRequest {
  readonly chatId: string;
  readonly transcriptViewId: string;
  readonly ordinal: number;
}

export interface ChatSearchNavigateResponse {
  readonly chatId: string;
  readonly ordinal: number;
}

export interface ChatSearchResult {
  chatId: string;
  transcriptViewId: string;
  score: number;
  matchedMessageCount: number;
  snippets: ChatSearchSnippet[];
}

export interface ChatSearchIndexStatus {
  indexedChatCount: number;
  pendingChatCount: number;
  failedChatCount: number;
  unindexedChatCount: number;
  unsupportedChatCount: number;
  resultsTruncated: boolean;
  failedChats: ChatSearchFailedChat[];
  failedChatsOmittedCount: number;
}

type ChatSearchFailureStage = 'adoption' | 'ledger' | 'indexing';
type ChatSearchFailureRecovery = 'source-required' | 'index-retry' | 'unknown';

interface ChatSearchFailedChat {
  readonly chatId: string;
  readonly transcriptViewId: string | null;
  readonly stage: ChatSearchFailureStage;
  readonly errorCode: string;
  readonly indexedThroughOrdinal: number | null;
  readonly targetThroughOrdinal: number | null;
  readonly recovery: ChatSearchFailureRecovery;
}

export interface ChatSearchPage {
  readonly offset: number;
  readonly limit: number;
  readonly total: number;
  readonly hasMore: boolean;
  readonly nextOffset: number | null;
}

export interface ChatSearchResponse {
  query: string;
  mode: ChatSearchResultMode;
  snippetLimit: number;
  results: ChatSearchResult[];
  page: ChatSearchPage;
  index: ChatSearchIndexStatus;
  removedStaleResultCount: number;
}

export function parseChatSearchResponse(
  request: ChatSearchRequest,
  value: unknown,
): ChatSearchResponse {
  const response = chatSearchRecord(value);
  if (!response || typeof response.query !== 'string') invalidChatSearchResponse('response');
  if (response.query !== request.query) invalidChatSearchResponse('query does not match request');
  const expectedMode = request.mode ?? 'page';
  const expectedSnippetLimit = request.snippetLimit ?? CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT;
  const expectedOffset = request.offset ?? 0;
  const expectedLimit = request.limit ?? CHAT_SEARCH_DEFAULT_PAGE_SIZE;
  if (response.mode !== expectedMode) invalidChatSearchResponse('mode does not match request');
  if (response.snippetLimit !== expectedSnippetLimit) {
    invalidChatSearchResponse('snippetLimit does not match request');
  }
  if (!Array.isArray(response.results)) invalidChatSearchResponse('results');
  const results = response.results.map((result) => parseChatSearchResult(
    result,
    expectedSnippetLimit,
  ));
  const page = chatSearchRecord(response.page);
  if (!page) invalidChatSearchResponse('page');
  const maximumLimit = expectedMode === 'prefix'
    ? CHAT_SEARCH_MAX_PREFIX_SIZE
    : CHAT_SEARCH_MAX_PAGE_SIZE;
  if (
    !isNonNegativeSafeInteger(page.offset)
    || page.offset > CHAT_SEARCH_MAX_OFFSET
    || page.offset !== expectedOffset
  ) invalidChatSearchResponse('offset does not match request');
  if (
    !isPositiveSafeInteger(page.limit)
    || page.limit > maximumLimit
    || page.limit !== expectedLimit
  ) invalidChatSearchResponse('limit does not match request');
  if (expectedMode === 'prefix' && (page.offset !== 0 || expectedSnippetLimit !== 1)) {
    invalidChatSearchResponse('prefix projection');
  }
  if (
    !isNonNegativeSafeInteger(page.total)
    || typeof page.hasMore !== 'boolean'
    || (page.nextOffset !== null && !isPositiveSafeInteger(page.nextOffset))
  ) invalidChatSearchResponse('page fields');
  if (page.hasMore !== (page.nextOffset !== null)) {
    invalidChatSearchResponse('cursor presence');
  }
  if (
    page.nextOffset !== null
    && (
      page.nextOffset <= page.offset
      || page.nextOffset > CHAT_SEARCH_MAX_OFFSET
      || page.nextOffset > page.offset + page.limit
      || page.nextOffset > page.total
    )
  ) invalidChatSearchResponse('cursor bounds');
  if (
    results.length > page.limit
    || results.length > Math.max(0, page.total - page.offset)
  ) invalidChatSearchResponse('result window');
  const index = parseChatSearchIndexStatus(response.index);
  if (
    !isNonNegativeSafeInteger(response.removedStaleResultCount)
    || results.length + response.removedStaleResultCount > page.limit
    || results.length + response.removedStaleResultCount > Math.max(0, page.total - page.offset)
  ) invalidChatSearchResponse('removed stale result count');
  return {
    query: response.query,
    mode: expectedMode,
    snippetLimit: expectedSnippetLimit,
    results,
    page: {
      offset: page.offset,
      limit: page.limit,
      total: page.total,
      hasMore: page.hasMore,
      nextOffset: page.nextOffset,
    },
    index,
    removedStaleResultCount: response.removedStaleResultCount,
  };
}

function parseChatSearchResult(value: unknown, snippetLimit: number): ChatSearchResult {
  const result = chatSearchRecord(value);
  if (
    !result
    || typeof result.chatId !== 'string'
    || result.chatId.length === 0
    || typeof result.transcriptViewId !== 'string'
    || result.transcriptViewId.length === 0
    || typeof result.score !== 'number'
    || !Number.isFinite(result.score)
    || !isNonNegativeSafeInteger(result.matchedMessageCount)
    || !Array.isArray(result.snippets)
    || result.snippets.length > snippetLimit
  ) invalidChatSearchResponse('result');
  const snippets = result.snippets.map((valueSnippet) => {
    const snippet = chatSearchRecord(valueSnippet);
    if (
      !snippet
      || !isPositiveSafeInteger(snippet.ordinal)
      || !['user', 'assistant', 'tool', 'system'].includes(String(snippet.role))
      || (snippet.timestamp !== null && typeof snippet.timestamp !== 'string')
      || typeof snippet.text !== 'string'
    ) invalidChatSearchResponse('snippet');
    return {
      ordinal: snippet.ordinal,
      role: snippet.role as ChatSearchSnippetRole,
      timestamp: snippet.timestamp,
      text: snippet.text,
    };
  });
  return {
    chatId: result.chatId,
    transcriptViewId: result.transcriptViewId,
    score: result.score,
    matchedMessageCount: result.matchedMessageCount,
    snippets,
  };
}

function parseChatSearchIndexStatus(value: unknown): ChatSearchIndexStatus {
  const index = chatSearchRecord(value);
  if (
    !index
    || !isNonNegativeSafeInteger(index.indexedChatCount)
    || !isNonNegativeSafeInteger(index.pendingChatCount)
    || !isNonNegativeSafeInteger(index.failedChatCount)
    || !isNonNegativeSafeInteger(index.unindexedChatCount)
    || !isNonNegativeSafeInteger(index.unsupportedChatCount)
    || typeof index.resultsTruncated !== 'boolean'
    || !Array.isArray(index.failedChats)
    || index.failedChats.length > CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS
    || !isNonNegativeSafeInteger(index.failedChatsOmittedCount)
  ) invalidChatSearchResponse('index');
  const failedChats = index.failedChats.map(parseFailedChat);
  if (
    new Set(failedChats.map((failure) => failure.chatId)).size !== failedChats.length
    || failedChats.length + index.failedChatsOmittedCount !== index.failedChatCount
  ) invalidChatSearchResponse('failed chat details');
  return {
    indexedChatCount: index.indexedChatCount,
    pendingChatCount: index.pendingChatCount,
    failedChatCount: index.failedChatCount,
    unindexedChatCount: index.unindexedChatCount,
    unsupportedChatCount: index.unsupportedChatCount,
    resultsTruncated: index.resultsTruncated,
    failedChats,
    failedChatsOmittedCount: index.failedChatsOmittedCount,
  };
}

function parseFailedChat(value: unknown): ChatSearchFailedChat {
  const failure = chatSearchRecord(value);
  if (
    !failure
    || typeof failure.chatId !== 'string'
    || !/^\d{16}$/u.test(failure.chatId)
    || (failure.transcriptViewId !== null && (
      typeof failure.transcriptViewId !== 'string'
      || failure.transcriptViewId.length === 0
      || failure.transcriptViewId.length > 512
    ))
    || !['adoption', 'ledger', 'indexing'].includes(String(failure.stage))
    || typeof failure.errorCode !== 'string'
    || !/^[A-Z][A-Z0-9_]{0,63}$/u.test(failure.errorCode)
    || !nullableNonNegativeSafeInteger(failure.indexedThroughOrdinal)
    || !nullableNonNegativeSafeInteger(failure.targetThroughOrdinal)
    || (failure.indexedThroughOrdinal !== null
      && failure.targetThroughOrdinal !== null
      && failure.indexedThroughOrdinal > failure.targetThroughOrdinal)
    || !['source-required', 'index-retry', 'unknown'].includes(String(failure.recovery))
  ) invalidChatSearchResponse('failed chat detail');
  return {
    chatId: failure.chatId,
    transcriptViewId: failure.transcriptViewId as string | null,
    stage: failure.stage as ChatSearchFailureStage,
    errorCode: failure.errorCode,
    indexedThroughOrdinal: failure.indexedThroughOrdinal as number | null,
    targetThroughOrdinal: failure.targetThroughOrdinal as number | null,
    recovery: failure.recovery as ChatSearchFailureRecovery,
  };
}

function chatSearchRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function isNonNegativeSafeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function isPositiveSafeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
}

function nullableNonNegativeSafeInteger(value: unknown): value is number | null {
  return value === null || isNonNegativeSafeInteger(value);
}

function invalidChatSearchResponse(reason: string): never {
  throw new Error(`Invalid chat search response: ${reason}`);
}

export type TranscriptSearchPhase =
  | 'disabled'
  | 'opening'
  | 'rebuilding'
  | 'ready'
  | 'degraded'
  | 'failed';

export interface TranscriptSearchStatusV1 {
  readonly version: 1;
  readonly phase: TranscriptSearchPhase;
  readonly chats: {
    readonly total: number;
    readonly indexed: number;
    readonly pending: number;
    readonly failed: number;
    readonly unindexed: number;
  };
  readonly queuedJobs: number;
  readonly resync: {
    readonly completedChats: number;
    readonly totalChats: number;
  } | null;
  readonly backlogRows: number;
  readonly activeChat: {
    readonly position: number;
    readonly total: number;
  } | null;
  readonly lastErrorCode: string | null;
  readonly updatedAt: string;
}

interface TranscriptSearchQueryStatsV1 {
  readonly served: number;
  readonly timedOut: number;
  readonly rejectedBusy: number;
  readonly p50Ms: number;
  readonly p95Ms: number;
  readonly maxMs: number;
  readonly admissionP50Ms: number;
  readonly admissionP95Ms: number;
  readonly admissionMaxMs: number;
  readonly totalP50Ms: number;
  readonly totalP95Ms: number;
  readonly totalMaxMs: number;
}

export type TranscriptSearchStatusResponse = TranscriptSearchStatusV1 & {
  readonly queryStats: TranscriptSearchQueryStatsV1;
};

const TRANSCRIPT_SEARCH_STATUS_KEYS = [
  'version',
  'phase',
  'chats',
  'queuedJobs',
  'resync',
  'backlogRows',
  'activeChat',
  'lastErrorCode',
  'updatedAt',
] as const;

const TRANSCRIPT_SEARCH_CHAT_KEYS = [
  'total',
  'indexed',
  'pending',
  'failed',
  'unindexed',
] as const;

const TRANSCRIPT_SEARCH_PHASES: readonly TranscriptSearchPhase[] = [
  'disabled',
  'opening',
  'rebuilding',
  'ready',
  'degraded',
  'failed',
];

export function isTranscriptSearchStatusV1(value: unknown): value is TranscriptSearchStatusV1 {
  const raw = chatSearchRecord(value);
  if (!raw || !hasExactChatSearchKeys(raw, TRANSCRIPT_SEARCH_STATUS_KEYS)) return false;
  return raw.version === 1
    && isTranscriptSearchPhase(raw.phase)
    && isTranscriptSearchChatCounts(raw.chats)
    && isNonNegativeSafeInteger(raw.queuedJobs)
    && isNonNegativeSafeInteger(raw.backlogRows)
    && isTranscriptSearchResync(raw.resync)
    && isTranscriptSearchActiveChat(raw.activeChat)
    && isTranscriptSearchErrorCode(raw.lastErrorCode)
    && isCanonicalChatSearchTimestamp(raw.updatedAt);
}

function isTranscriptSearchPhase(value: unknown): value is TranscriptSearchPhase {
  return typeof value === 'string'
    && TRANSCRIPT_SEARCH_PHASES.includes(value as TranscriptSearchPhase);
}

function isTranscriptSearchChatCounts(
  value: unknown,
): value is TranscriptSearchStatusV1['chats'] {
  const chats = chatSearchRecord(value);
  if (!chats || !hasExactChatSearchKeys(chats, TRANSCRIPT_SEARCH_CHAT_KEYS)) return false;
  if (
    !isNonNegativeSafeInteger(chats.total)
    || !isNonNegativeSafeInteger(chats.indexed)
    || !isNonNegativeSafeInteger(chats.pending)
    || !isNonNegativeSafeInteger(chats.failed)
    || !isNonNegativeSafeInteger(chats.unindexed)
  ) {
    return false;
  }
  return chats.indexed + chats.pending + chats.failed + chats.unindexed >= chats.total;
}

function isTranscriptSearchResync(
  value: unknown,
): value is TranscriptSearchStatusV1['resync'] {
  if (value === null) return true;
  const progress = chatSearchRecord(value);
  return progress !== null
    && hasExactChatSearchKeys(progress, ['completedChats', 'totalChats'])
    && isNonNegativeSafeInteger(progress.completedChats)
    && isNonNegativeSafeInteger(progress.totalChats)
    && progress.totalChats >= progress.completedChats;
}

function isTranscriptSearchActiveChat(
  value: unknown,
): value is TranscriptSearchStatusV1['activeChat'] {
  if (value === null) return true;
  const progress = chatSearchRecord(value);
  return progress !== null
    && hasExactChatSearchKeys(progress, ['position', 'total'])
    && isNonNegativeSafeInteger(progress.position)
    && isNonNegativeSafeInteger(progress.total)
    && progress.total >= progress.position;
}

function isTranscriptSearchErrorCode(value: unknown): value is string | null {
  return value === null
    || (typeof value === 'string' && /^[A-Z][A-Z0-9_]{0,63}$/u.test(value));
}

function hasExactChatSearchKeys(
  value: object,
  expected: readonly string[],
): boolean {
  const keys = Object.keys(value);
  return keys.length === expected.length && expected.every((key) => Object.hasOwn(value, key));
}

function isCanonicalChatSearchTimestamp(value: unknown): value is string {
  if (typeof value !== 'string') return false;
  const timestamp = Date.parse(value);
  return Number.isFinite(timestamp) && new Date(timestamp).toISOString() === value;
}
