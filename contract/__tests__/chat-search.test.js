import { describe, expect, it } from 'bun:test';
import { parseChatSearch, serializeChatFilter } from '../chat-filter-query.ts';
import { parseChatSearchResponse } from '../chat-search.ts';

const CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS = 20;

const request = {
  query: 'needle',
  mode: 'page',
  offset: 0,
  limit: 20,
  snippetLimit: 3,
};

function response() {
  return {
    query: 'needle',
    mode: 'page',
    snippetLimit: 3,
    results: [{
      chatId: '1785337200123456',
      transcriptViewId: 'view-1',
      score: 1.25,
      matchedMessageCount: 2,
      snippets: [{
        ordinal: 84,
        role: 'assistant',
        timestamp: '2026-09-07T00:00:00.000Z',
        text: 'the needle',
      }],
    }],
    page: { offset: 0, limit: 20, total: 1, hasMore: false, nextOffset: null },
    index: {
      indexedChatCount: 1,
      pendingChatCount: 0,
      failedChatCount: 0,
      unindexedChatCount: 0,
      unsupportedChatCount: 0,
      resultsTruncated: false,
      failedChats: [],
      failedChatsOmittedCount: 0,
    },
    removedStaleResultCount: 0,
  };
}

describe('chat search contracts', () => {
  it('retains quoted Unicode whitespace through filter serialization', () => {
    for (const whitespace of ['\u00a0', '\u0085', '\ufeff']) {
      const filter = parseChatSearch(`"alpha${whitespace}beta"`);
      expect(parseChatSearch(serializeChatFilter(filter))).toEqual(filter);
    }
  });

  it('parses a correlated search page and rejects malformed relations', () => {
    expect(parseChatSearchResponse(request, response())).toEqual(response());
    expect(() => parseChatSearchResponse(request, {
      ...response(),
      query: 'different',
    })).toThrow('query does not match request');
    expect(() => parseChatSearchResponse(request, {
      ...response(),
      page: { ...response().page, offset: 1 },
    })).toThrow('offset does not match request');
    expect(() => parseChatSearchResponse(request, {
      ...response(),
      results: [{ ...response().results[0], snippets: [{ ordinal: 0 }] }],
    })).toThrow('Invalid chat search response');
    expect(() => parseChatSearchResponse(request, {
      ...response(),
      page: { ...response().page, hasMore: true },
    })).toThrow('cursor presence');
    expect(() => parseChatSearchResponse(request, {
      ...response(),
      removedStaleResultCount: 20,
    })).toThrow('removed stale result count');
  });

  it('strictly validates bounded failed-chat details', () => {
    const failure = (index, overrides = {}) => ({
      chatId: String(1_785_337_200_000_000 + index),
      transcriptViewId: `view-${index}`,
      stage: 'indexing',
      errorCode: 'SEARCH_ROW_INVALID',
      indexedThroughOrdinal: 2,
      targetThroughOrdinal: 3,
      recovery: 'index-retry',
      ...overrides,
    });
    const failures = Array.from(
      { length: CHAT_SEARCH_MAX_FAILED_CHAT_DETAILS },
      (_, index) => failure(index),
    );
    const valid = response();
    valid.index = {
      ...valid.index,
      failedChatCount: failures.length + 5,
      failedChats: failures,
      failedChatsOmittedCount: 5,
    };
    expect(parseChatSearchResponse(request, valid).index).toEqual(valid.index);

    for (const failedChats of [
      [...failures, failure(21)],
      [failure(0), failure(0)],
      [failure(0, { stage: 'provider' })],
      [failure(0, { errorCode: 'not bounded' })],
      [failure(0, { indexedThroughOrdinal: 4 })],
      [failure(0, { recovery: 'retry-source' })],
    ]) {
      const invalid = response();
      invalid.index = {
        ...invalid.index,
        failedChatCount: failedChats.length,
        failedChats,
      };
      expect(() => parseChatSearchResponse(request, invalid))
        .toThrow('Invalid chat search response');
    }

    const countMismatch = response();
    countMismatch.index = {
      ...countMismatch.index,
      failedChatCount: 2,
      failedChats: [failure(0)],
      failedChatsOmittedCount: 0,
    };
    expect(() => parseChatSearchResponse(request, countMismatch))
      .toThrow('failed chat details');
  });
});
