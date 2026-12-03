import type { Database } from 'bun:sqlite';
import type {
  ChatSearchIndexStatus,
  ChatSearchFailedChat,
  ChatSearchPage,
  ChatSearchClauseV1,
  ChatSearchQueryV1,
  ChatSearchResult,
  ChatSearchResultMode,
  ChatSearchSnippetRole,
  ChatSearchTokenV1,
  TranscriptSearchAllowedChat,
} from '@garcon/contract/chat-search';
import {
  classifyChatSearchFailureRecovery,
  CHAT_SEARCH_DEFAULT_PAGE_SIZE,
  CHAT_SEARCH_MAX_OFFSET,
  CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS,
  CHAT_SEARCH_MAX_PAGE_SIZE,
  CHAT_SEARCH_MAX_PREFIX_SIZE,
  CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS,
  CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT,
  CHAT_SEARCH_MAX_TERMS,
  CHAT_SEARCH_MAX_WORDS,
} from '@garcon/contract/chat-search';
import type { TranscriptSearchOrder } from './worker-protocol.js';

const SNIPPET_PREFIX = '... ';
const SNIPPET_SUFFIX = ' ...';
const MAX_SNIPPET_LEADING_CONTEXT_CHARS = 160;
const MAX_SNIPPET_CHARS = CHAT_SEARCH_MAX_SNIPPET_CODE_POINTS
  - [...SNIPPET_PREFIX].length
  - [...SNIPPET_SUFFIX].length;
export const SEARCH_QUERY_MATCH_ROW_LIMIT = 10_000;

const SEARCHABLE_STATE_JOIN = `
    JOIN search_chat_state state ON state.chat_id = chunks.chat_id
      AND state.transcript_view_id = chunks.transcript_view_id
      AND state.status IN ('pending', 'indexed')
      AND chunks.ordinal <= state.indexed_through
`;

interface CompiledTerm {
  query: string;
  words: string[];
  normalizedWords: string[];
  exactPhrase: boolean;
  prefixWords: boolean[];
  literalPattern: RegExp | null;
}

interface ResultRow {
  chatId: string;
  transcriptViewId: string;
  rank: number;
}

interface FtsSnippetMatchRow {
  rowId: number;
  chatId: string;
  transcriptViewId: string;
  ordinal: number;
  role: number;
  timestamp: string | null;
  rank: number;
}

interface SnippetToken {
  normalized: string;
  start: number;
  end: number;
}

interface SnippetAnchor {
  tokenIndex: number;
  start: number;
  end: number;
}

interface SnippetMatch {
  matchedMessageCount: number;
  ranked: FtsSnippetMatchRow[];
}

function escapeFtsWord(word: string): string {
  return `"${word.replaceAll('"', '""')}"`;
}

function wordsIn(value: string): string[] {
  return value.match(/[\p{L}\p{N}_]+/gu) ?? [];
}

function normalizeFtsToken(value: string): string {
  return value.normalize('NFD').replace(/\p{M}+/gu, '').toLowerCase();
}

function tokenizeForSnippet(body: string): SnippetToken[] {
  return [...body.matchAll(/[\p{L}\p{N}_]+/gu)].map((match) => ({
    normalized: normalizeFtsToken(match[0]),
    start: match.index,
    end: match.index + match[0].length,
  }));
}

function tokenMatchesWord(token: SnippetToken, normalizedWord: string, prefix: boolean): boolean {
  return prefix ? token.normalized.startsWith(normalizedWord) : token.normalized === normalizedWord;
}

function matchSnippetTerm(
  body: string,
  tokens: SnippetToken[],
  term: CompiledTerm,
): SnippetAnchor | null {
  if (term.literalPattern) {
    const match = term.literalPattern.exec(body);
    if (!match) return null;
    const index = tokens.findIndex((token) => token.end > match.index);
    if (index < 0) return null;
    return { tokenIndex: index, start: match.index, end: match.index + match[0].length };
  }
  if (term.exactPhrase) {
    for (let start = 0; start + term.words.length <= tokens.length; start += 1) {
      if (term.normalizedWords.every(
        (word, offset) => tokenMatchesWord(tokens[start + offset], word, false),
      )) {
        return {
          tokenIndex: start,
          start: tokens[start].start,
          end: tokens[start + term.words.length - 1].end,
        };
      }
    }
    return null;
  }

  let firstTokenIndex = Number.POSITIVE_INFINITY;
  for (let wordIndex = 0; wordIndex < term.words.length; wordIndex += 1) {
    const prefix = term.prefixWords[wordIndex];
    const word = term.normalizedWords[wordIndex];
    let firstMatch = -1;
    for (let index = 0; index < tokens.length; index += 1) {
      if (!tokenMatchesWord(tokens[index], word, prefix)) continue;
      if (firstMatch < 0) firstMatch = index;
    }
    if (firstMatch < 0) return null;
    firstTokenIndex = Math.min(firstTokenIndex, firstMatch);
  }
  return {
    tokenIndex: firstTokenIndex,
    start: tokens[firstTokenIndex].start,
    end: tokens[firstTokenIndex].end,
  };
}

function matchSnippetTerms(
  body: string,
  tokens: SnippetToken[],
  terms: readonly CompiledTerm[],
): SnippetAnchor | null {
  let firstMatch: SnippetAnchor | null = null;
  let firstLiteralMatch: SnippetAnchor | null = null;
  for (const term of terms) {
    const match = matchSnippetTerm(body, tokens, term);
    if (match === null) continue;
    if (firstMatch === null || match.start < firstMatch.start) firstMatch = match;
    if (term.literalPattern && (firstLiteralMatch === null || match.start < firstLiteralMatch.start)) {
      firstLiteralMatch = match;
    }
  }
  return firstLiteralMatch ?? firstMatch;
}

function publicRole(role: number): ChatSearchSnippetRole {
  if (role === 0) return 'user';
  if (role === 1) return 'assistant';
  if (role === 2) return 'tool';
  return 'system';
}

function resultKey(chatId: string, transcriptViewId: string): string {
  return `${chatId.length}:${chatId}${transcriptViewId}`;
}

function snippetWindow(body: string, tokens: SnippetToken[], firstMatch: SnippetAnchor | null): string {
  if (tokens.length === 0) return '';
  const anchor = firstMatch ?? { tokenIndex: 0, start: tokens[0].start, end: tokens[0].end };
  const startToken = Math.max(0, anchor.tokenIndex - 8);
  const endToken = Math.min(tokens.length, startToken + 32);
  const start = startToken === 0 ? 0 : Math.min(tokens[startToken].start, anchor.start);
  const end = Math.max(
    anchor.end,
    endToken === tokens.length ? body.length : tokens[endToken].start,
  );
  const context = [...body.slice(start, anchor.start)];
  const matchLength = [...body.slice(anchor.start, anchor.end)].length;
  const contextBudget = Math.max(0, Math.min(
    MAX_SNIPPET_LEADING_CONTEXT_CHARS,
    MAX_SNIPPET_CHARS - matchLength,
  ));
  const contextStart = Math.max(0, context.length - contextBudget);
  const raw = context.slice(contextStart).join('') + body.slice(anchor.start, end);
  const normalized = raw.replace(/[\s\p{White_Space}]+/gu, ' ').trim();
  const characters = [...normalized];
  const text = characters.slice(0, MAX_SNIPPET_CHARS).join('');
  const hasPrefix = start > 0 || contextStart > 0;
  const hasSuffix = end < body.length || characters.length > MAX_SNIPPET_CHARS;
  return `${hasPrefix ? SNIPPET_PREFIX : ''}${text}${hasSuffix ? SNIPPET_SUFFIX : ''}`;
}

function compileLiteralPattern(clause: ChatSearchClauseV1, words: readonly string[]): RegExp | null {
  if (clause.kind !== 'literal') return null;
  const literalWords = typeof clause.text === 'string' ? wordsIn(clause.text) : [];
  if (typeof clause.text !== 'string'
      || literalWords.length !== words.length
      || literalWords.some((word, index) => word !== words[index])
      || clause.tokens.some((token) => token.match !== 'exact')) {
    throw new RangeError('Transcript search literal is invalid');
  }
  const escapedText = clause.text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
    .replaceAll(' ', '[\\s\\p{White_Space}]+');
  const wordCharacter = '[\\p{L}\\p{N}\\p{M}_]';
  const startBoundary = /^[\p{L}\p{N}\p{M}_]/u.test(clause.text) ? `(?<!${wordCharacter})` : '';
  const endBoundary = /[\p{L}\p{N}\p{M}_]$/u.test(clause.text) ? `(?!${wordCharacter})` : '';
  return new RegExp(`${startBoundary}${escapedText}${endBoundary}`, 'iu');
}

function compileStructuredTerms(query: ChatSearchQueryV1): CompiledTerm[] {
  if (query.version !== 1 || !Array.isArray(query.clauses)
      || query.clauses.length > CHAT_SEARCH_MAX_TERMS) {
    throw new RangeError(`Transcript search accepts at most ${CHAT_SEARCH_MAX_TERMS} terms`);
  }
  let wordCount = 0;
  return query.clauses.map((clause: ChatSearchClauseV1) => {
    if ((clause.kind !== 'phrase' && clause.kind !== 'all-words' && clause.kind !== 'literal')
        || !Array.isArray(clause.tokens) || clause.tokens.length === 0) {
      throw new RangeError('Transcript search query is invalid');
    }
    wordCount += clause.tokens.length;
    if (wordCount > CHAT_SEARCH_MAX_WORDS) {
      throw new RangeError(`Transcript search accepts at most ${CHAT_SEARCH_MAX_WORDS} words`);
    }
    const words = clause.tokens.map((token: ChatSearchTokenV1) => {
      const parsed = wordsIn(token.text);
      if (parsed.length !== 1
          || normalizeFtsToken(parsed[0]) !== token.normalized
          || (token.match !== 'exact' && token.match !== 'prefix')) {
        throw new RangeError('Transcript search token is invalid');
      }
      return parsed[0];
    });
    const literalPattern = compileLiteralPattern(clause, words);
    const exactPhrase = clause.kind !== 'all-words';
    const prefixWords = clause.tokens.map(
      (token: ChatSearchTokenV1) => !exactPhrase && token.match === 'prefix',
    );
    let ftsQuery: string;
    if (exactPhrase) {
      const phraseText = clause.kind === 'literal' ? clause.text : words.join(' ');
      ftsQuery = escapeFtsWord(phraseText.replace(/[\u0000\p{Cs}]/gu, ' '));
    } else {
      ftsQuery = words.map((word, index) => {
        const escapedWord = escapeFtsWord(word);
        return prefixWords[index] ? `${escapedWord}*` : escapedWord;
      }).join(' AND ');
    }
    return {
      query: ftsQuery,
      words,
      normalizedWords: clause.tokens.map((token: ChatSearchTokenV1) => token.normalized),
      exactPhrase,
      prefixWords,
      literalPattern,
    };
  });
}

function clampLimit(limit: number | undefined, mode: ChatSearchResultMode): number {
  if (!Number.isInteger(limit)) return CHAT_SEARCH_DEFAULT_PAGE_SIZE;
  const maximum = mode === 'prefix' ? CHAT_SEARCH_MAX_PREFIX_SIZE : CHAT_SEARCH_MAX_PAGE_SIZE;
  return Math.min(maximum, Math.max(1, Number(limit)));
}

function clampOffset(offset: number | undefined): number {
  if (!Number.isSafeInteger(offset)) return 0;
  return Math.min(CHAT_SEARCH_MAX_OFFSET, Math.max(0, Number(offset)));
}

function clampSnippetLimit(snippetLimit: number | undefined): number {
  if (!Number.isInteger(snippetLimit)) return CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT;
  return Math.min(CHAT_SEARCH_MAX_SNIPPETS_PER_CHAT, Math.max(1, Number(snippetLimit)));
}

function prepareAllowed(allowedChats: readonly TranscriptSearchAllowedChat[]): TranscriptSearchAllowedChat[] {
  const prepared = new Map<string, TranscriptSearchAllowedChat>();
  for (const entry of allowedChats) {
    const chatId = entry.chatId.trim();
    const transcriptViewId = entry.transcriptViewId.trim();
    if (!chatId || !transcriptViewId) continue;
    if (!Number.isSafeInteger(entry.throughOrdinal) || entry.throughOrdinal < 0) {
      throw new RangeError('Transcript search allowlist frontier is invalid');
    }
    const existing = prepared.get(chatId);
    if (existing && (
      existing.transcriptViewId !== transcriptViewId
      || existing.throughOrdinal !== entry.throughOrdinal
    )) {
      throw new RangeError('Transcript search allowlist has contradictory snapshots');
    }
    prepared.set(chatId, { chatId, transcriptViewId, throughOrdinal: entry.throughOrdinal });
  }
  return [...prepared.values()];
}

function stageAllowedChats(
  db: Database,
  allowed: readonly TranscriptSearchAllowedChat[],
): void {
  db.exec(`
    CREATE TEMP TABLE IF NOT EXISTS search_allowed_chats (
      chat_id TEXT PRIMARY KEY,
      transcript_view_id TEXT NOT NULL,
      through_ordinal INTEGER NOT NULL
    ) WITHOUT ROWID, STRICT;
    DELETE FROM temp.search_allowed_chats;
  `);
  db.query(`
    INSERT INTO temp.search_allowed_chats(chat_id, transcript_view_id, through_ordinal)
    SELECT json_extract(value, '$.chatId'), json_extract(value, '$.transcriptViewId'),
      json_extract(value, '$.throughOrdinal')
    FROM json_each(?)
  `).run(JSON.stringify(allowed));
}

function retainSnippetCandidate(
  match: SnippetMatch,
  row: FtsSnippetMatchRow,
  snippetLimit: number,
): void {
  match.matchedMessageCount += 1;
  match.ranked.push(row);
  match.ranked.sort((left, right) =>
    left.rank - right.rank || left.ordinal - right.ordinal);
  if (match.ranked.length > snippetLimit) match.ranked.pop();
}

function hydrateSnippets(
  db: Database,
  resultRows: readonly ResultRow[],
  terms: readonly CompiledTerm[],
  matches: ReadonlyMap<string, SnippetMatch>,
): Map<string, { matchedMessageCount: number; snippets: ChatSearchResult['snippets'] }> {
  const bodyStatement = db.prepare<{ body: string }, [number]>('SELECT body FROM search_chunks WHERE id = ?');
  try {
    return new Map(resultRows.flatMap((result) => {
      const key = resultKey(result.chatId, result.transcriptViewId);
      const match = matches.get(key);
      if (!match) return [];
      return [[key, {
        matchedMessageCount: match.matchedMessageCount,
        snippets: match.ranked.map((candidate) => {
          const body = bodyStatement.get(candidate.rowId)?.body ?? '';
          const tokens = tokenizeForSnippet(body);
          const firstMatch = matchSnippetTerms(body, tokens, terms);
          return {
            ordinal: Number(candidate.ordinal),
            role: publicRole(candidate.role),
            timestamp: candidate.timestamp,
            text: snippetWindow(body, tokens, firstMatch),
          };
        }),
      }] as const];
    }));
  } finally {
    bodyStatement.finalize();
  }
}

function searchIndexStatusForPreparedAllowed(
  db: Database,
  allowed: readonly TranscriptSearchAllowedChat[],
): ChatSearchIndexStatus {
  if (allowed.length === 0) {
    return {
      indexedChatCount: 0,
      pendingChatCount: 0,
      failedChatCount: 0,
      unindexedChatCount: 0,
      unsupportedChatCount: 0,
      resultsTruncated: false,
      failedChats: [],
      failedChatsOmittedCount: 0,
    };
  }
  return db.transaction((): ChatSearchIndexStatus => {
    const counts = db.query<{
      indexed: number;
      failed: number;
    }, []>(`
      SELECT
        COALESCE(SUM(CASE WHEN state.status = 'indexed'
          AND state.indexed_through >= allowed.through_ordinal THEN 1 ELSE 0 END), 0) AS indexed,
        COALESCE(SUM(CASE WHEN state.status = 'failed' THEN 1 ELSE 0 END), 0) AS failed
      FROM temp.search_allowed_chats allowed
      LEFT JOIN search_chat_state state ON state.chat_id = allowed.chat_id
        AND state.transcript_view_id = allowed.transcript_view_id
    `).get() ?? { indexed: 0, failed: 0 };
    const indexedChatCount = Number(counts.indexed);
    const failedChatCount = Number(counts.failed);
    const failedChats = db.query<{
      chatId: string;
      transcriptViewId: string;
      indexedThroughOrdinal: number;
      targetThroughOrdinal: number;
      errorCode: string | null;
    }, [number]>(`
      SELECT
        state.chat_id AS chatId,
        state.transcript_view_id AS transcriptViewId,
        state.indexed_through AS indexedThroughOrdinal,
        state.target_through AS targetThroughOrdinal,
        state.last_error_code AS errorCode
      FROM temp.search_allowed_chats allowed
      JOIN search_chat_state state ON state.chat_id = allowed.chat_id
        AND state.transcript_view_id = allowed.transcript_view_id
      WHERE state.status = 'failed'
      ORDER BY state.chat_id ASC
      LIMIT ?
    `).all(CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS).map((failure): ChatSearchFailedChat => ({
      chatId: failure.chatId,
      transcriptViewId: failure.transcriptViewId,
      stage: 'indexing',
      errorCode: failure.errorCode ?? 'SEARCH_INDEX_FAILED',
      indexedThroughOrdinal: Number(failure.indexedThroughOrdinal),
      targetThroughOrdinal: Number(failure.targetThroughOrdinal),
      recovery: classifyChatSearchFailureRecovery(
        'indexing',
        failure.errorCode ?? 'SEARCH_INDEX_FAILED',
      ),
    }));
    return {
      indexedChatCount,
      failedChatCount,
      unindexedChatCount: 0,
      unsupportedChatCount: 0,
      resultsTruncated: false,
      failedChats,
      failedChatsOmittedCount: Math.max(0, failedChatCount - failedChats.length),
      pendingChatCount: Math.max(
        0,
        allowed.length - indexedChatCount - failedChatCount,
      ),
    };
  })();
}

interface TermMatch extends ResultRow {
  readonly rows: FtsSnippetMatchRow[];
}

function collectBoundedTermMatches(
  db: Database,
  term: CompiledTerm,
): { matches: Map<string, TermMatch>; truncated: boolean } {
  const rows = db.query<FtsSnippetMatchRow, [string, number]>(`
    SELECT
      chunks.id AS rowId,
      chunks.chat_id AS chatId,
      chunks.transcript_view_id AS transcriptViewId,
      chunks.ordinal AS ordinal,
      chunks.role AS role,
      chunks.timestamp AS timestamp,
      search_chunks_fts.rank AS rank
    FROM search_chunks_fts
    JOIN search_chunks chunks ON chunks.id = search_chunks_fts.rowid
    ${SEARCHABLE_STATE_JOIN}
    JOIN temp.search_allowed_chats allowed ON allowed.chat_id = chunks.chat_id
      AND allowed.transcript_view_id = chunks.transcript_view_id
      AND chunks.ordinal <= allowed.through_ordinal
    WHERE search_chunks_fts MATCH ?
    ORDER BY search_chunks_fts.rowid DESC
    LIMIT ?
  `).all(`body:(${term.query})`, SEARCH_QUERY_MATCH_ROW_LIMIT + 1);
  const truncated = rows.length > SEARCH_QUERY_MATCH_ROW_LIMIT;
  if (truncated) rows.length = SEARCH_QUERY_MATCH_ROW_LIMIT;
  const matches = new Map<string, TermMatch>();
  // Preserves the FTS sampling ceiling even when no candidate passes literal verification.
  const bodyStatement = term.literalPattern
    ? db.prepare<{ body: string }, [number]>('SELECT body FROM search_chunks WHERE id = ?')
    : null;
  try {
    for (const row of rows) {
      if (bodyStatement && term.literalPattern) {
        const body = bodyStatement.get(row.rowId)?.body ?? '';
        if (!term.literalPattern.test(body)) continue;
      }
      const key = resultKey(row.chatId, row.transcriptViewId);
      const current = matches.get(key) ?? {
        chatId: row.chatId,
        transcriptViewId: row.transcriptViewId,
        rank: row.rank,
        rows: [],
      };
      current.rank = Math.min(current.rank, row.rank);
      current.rows.push(row);
      matches.set(key, current);
    }
  } finally {
    bodyStatement?.finalize();
  }
  return { matches, truncated };
}

function compareResultRows(
  left: ResultRow,
  right: ResultRow,
  order: TranscriptSearchOrder,
  priorityByChatId: ReadonlyMap<string, number> | null,
): number {
  if (order === 'allowlist') {
    const priority = (priorityByChatId?.get(left.chatId) ?? Number.MAX_SAFE_INTEGER)
      - (priorityByChatId?.get(right.chatId) ?? Number.MAX_SAFE_INTEGER);
    if (priority !== 0) return priority;
  } else {
    const rank = left.rank - right.rank;
    if (rank !== 0) return rank;
  }
  return left.chatId.localeCompare(right.chatId)
    || left.transcriptViewId.localeCompare(right.transcriptViewId);
}

function collectBoundedSearch(
  db: Database,
  terms: CompiledTerm[],
  allowed: readonly TranscriptSearchAllowedChat[],
  options: {
    readonly order: TranscriptSearchOrder;
    readonly offset: number;
    readonly limit: number;
    readonly snippetLimit: number;
  },
): {
  resultRows: ResultRow[];
  snippetByChat: Map<string, {
    matchedMessageCount: number;
    snippets: ChatSearchResult['snippets'];
  }>;
  page: ChatSearchPage;
  truncated: boolean;
} {
  const termMatches = terms.map((term) => collectBoundedTermMatches(db, term));
  const first = termMatches[0]?.matches ?? new Map<string, TermMatch>();
  const priorityByChatId = options.order === 'allowlist'
    ? new Map(allowed.map((entry, index) => [entry.chatId, index]))
    : null;
  const orderedRows = [...first.entries()]
    .filter(([key]) => termMatches.every((term) => term.matches.has(key)))
    .map(([key, match]) => ({
      chatId: match.chatId,
      transcriptViewId: match.transcriptViewId,
      rank: termMatches.reduce((sum, term) => sum + term.matches.get(key)!.rank, 0),
    }))
    .sort((left, right) => compareResultRows(left, right, options.order, priorityByChatId));
  const resultRows = orderedRows.slice(options.offset, options.offset + options.limit);
  const nextOffset = options.offset + resultRows.length;
  const hasMore = nextOffset < orderedRows.length;
  const snippets = new Map<string, SnippetMatch>();
  for (const result of resultRows) {
    const key = resultKey(result.chatId, result.transcriptViewId);
    const rows = new Map<number, FtsSnippetMatchRow>();
    for (const term of termMatches) {
      for (const row of term.matches.get(key)?.rows ?? []) rows.set(row.rowId, row);
    }
    const match: SnippetMatch = { matchedMessageCount: 0, ranked: [] };
    for (const row of rows.values()) retainSnippetCandidate(match, row, options.snippetLimit);
    snippets.set(key, match);
  }
  return {
    resultRows,
    snippetByChat: hydrateSnippets(db, resultRows, terms, snippets),
    page: {
      offset: options.offset,
      limit: options.limit,
      total: orderedRows.length,
      hasMore,
      nextOffset: hasMore ? nextOffset : null,
    },
    truncated: termMatches.some((term) => term.truncated),
  };
}

export function searchTranscriptIndexV1(
  db: Database,
  options: {
    query: ChatSearchQueryV1;
    allowedChats: readonly TranscriptSearchAllowedChat[];
    order?: TranscriptSearchOrder;
    mode?: ChatSearchResultMode;
    offset?: number;
    limit?: number;
    snippetLimit?: number;
  },
): {
  mode: ChatSearchResultMode;
  snippetLimit: number;
  results: ChatSearchResult[];
  page: ChatSearchPage;
  index: ChatSearchIndexStatus;
} {
  const mode = options.mode ?? 'page';
  const snippetLimit = clampSnippetLimit(options.snippetLimit);
  if (mode === 'prefix' && (options.offset ?? 0) !== 0) {
    throw new RangeError('Transcript search prefix offset must be zero');
  }
  if (mode === 'prefix' && snippetLimit !== 1) {
    throw new RangeError('Transcript search prefix requires one snippet');
  }
  const allowed = prepareAllowed(options.allowedChats);
  stageAllowedChats(db, allowed);
  const index = searchIndexStatusForPreparedAllowed(db, allowed);
  const terms = compileStructuredTerms(options.query);
  const limit = clampLimit(options.limit, mode);
  const offset = clampOffset(options.offset);
  const emptyPage: ChatSearchPage = {
    offset,
    limit,
    total: 0,
    hasMore: false,
    nextOffset: null,
  };
  if (allowed.length === 0 || terms.length === 0) {
    return { mode, snippetLimit, results: [], page: emptyPage, index };
  }
  const { resultRows, snippetByChat, page, truncated } = collectBoundedSearch(
    db,
    terms,
    allowed,
    { order: options.order ?? 'relevance', offset, limit, snippetLimit },
  );
  return {
    mode,
    snippetLimit,
    results: resultRows.map((row) => {
      const snippets = snippetByChat.get(resultKey(row.chatId, row.transcriptViewId))
        ?? { matchedMessageCount: 0, snippets: [] };
      return {
        chatId: row.chatId,
        transcriptViewId: row.transcriptViewId,
        score: -Number(row.rank || 0),
        matchedMessageCount: snippets.matchedMessageCount,
        snippets: snippets.snippets,
      };
    }),
    page,
    index: { ...index, resultsTruncated: truncated },
  };
}
