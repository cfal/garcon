import type { ChatListResponse } from '../../../../../common/chat-list.ts';
import type { ChatSearchResponse, ChatSearchSnippetRole } from '../../../../../common/chat-search.ts';

const otherChatId = '1785337200123457';
const unsafe = 'Synthetic\x1b]52;c;YWJj\x07\u009b\u202e';

export function searchCatalog(mode: string, catalog: ChatListResponse): ChatListResponse {
  const [match] = catalog.sessions;
  if (!match) throw new Error('Chat search fixture needs a chat');
  if (mode === 'search-candidate-limit') {
    const sessions = Array.from({ length: 10_001 }, (_, index) => ({
      ...match, id: String(1_785_337_200_000_000 + index),
    }));
    return { sessions, total: sessions.length, lastSelectedChatId: null };
  }
  if (mode === 'search-parent-dates') {
    const child = { ...match, parentChatId: otherChatId,
      activity: { ...match.activity, lastActivityAt: '2026-09-03T00:00:00.000Z' } };
    const sessions = [child, ...catalog.sessions.slice(1)];
    return { ...catalog, sessions };
  }
  if (mode.startsWith('search-unsafe')) {
    return { ...catalog, sessions: [{ ...match, title: unsafe }, ...catalog.sessions.slice(1)] };
  }
  return catalog;
}

export function searchFixture(mode: string, response: ChatSearchResponse): ChatSearchResponse {
  const hit = response.results[0];
  if (mode.startsWith('search-role-')) {
    const role = mode.slice('search-role-'.length) as ChatSearchSnippetRole;
    if (!hit) throw new Error('Missing search hit');
    response.results = [{ ...hit, snippets: hit.snippets.map((snippet) => ({
      ...snippet, role, ordinal: role === 'tool' ? 4 : snippet.ordinal,
    })) }];
  }
  if (mode.startsWith('search-unsafe') && hit) {
    response.results = [
      { ...hit, snippets: hit.snippets.map((snippet) => ({ ...snippet, text: unsafe })) },
      { ...hit, chatId: otherChatId, snippets: [] },
    ];
    response.page.total = 2;
  }
  if (['search-empty', 'search-empty-positive', 'search-coverage', 'search-stale'].includes(mode)) {
    response.index.pendingChatCount = 0;
    response.results = mode === 'search-stale' ? response.results : [];
    response.page.total = mode === 'search-empty' ? 0 : mode === 'search-empty-positive' ? 1 : 30;
    if (response.page.total === 30) {
      response.page.hasMore = true;
      response.page.nextOffset = response.page.limit;
    }
    if (mode === 'search-stale') response.removedStaleResultCount = 1;
    if (mode === 'search-coverage') {
      if (!hit) throw new Error('Missing search hit');
      response.index = {
        ...response.index, pendingChatCount: 2, failedChatCount: 3, unindexedChatCount: 4,
        unsupportedChatCount: 5, resultsTruncated: true, failedChatsOmittedCount: 1,
        failedChats: [{
          chatId: hit.chatId, transcriptViewId: null, stage: 'adoption', errorCode: 'TRANSCRIPT_UNAVAILABLE',
          indexedThroughOrdinal: null, targetThroughOrdinal: null, recovery: 'source-required',
        }, {
          chatId: otherChatId, transcriptViewId: 'view-2', stage: 'indexing', errorCode: 'SEARCH_INDEX_FAILED',
          indexedThroughOrdinal: 10, targetThroughOrdinal: 20, recovery: 'index-retry',
        }],
      };
    }
  }
  return response;
}
