import { describe, expect, it, mock } from 'bun:test';

import { compareChatOrderNewestFirst } from '../../../../../../common/chat-order-sort.js';
import { compileChatSearchQuery } from '../../../../../../common/chat-search.js';
import { parseChatSearch } from '../../../../../../common/chat-filter-query.js';
import createChatRoutes from '../chats.js';
import { TranscriptSearchUnavailableError } from '../../chats/search/errors.js';
import { TranscriptSearchSettingsError } from '../../chats/search/settings-coordinator.js';
import { createRouteCommandLedger, createRouteCommandService } from './chat-routes-test-utils.js';

function createRoutesFixture({
  lastActivityAtByChat = {},
  createdAtByChat = {},
  withoutSearchIndex = false,
  withoutSearchMaintenance = false,
} = {}) {
  const sessions = {
    c1: {
      agentId: 'claude',
      agentSessionId: 's1',
      projectPath: '/tmp/project',
      nativePath: null,
      tags: [],
      model: 'sonnet',
    },
    c2: {
      agentId: 'codex',
      agentSessionId: 's2',
      projectPath: '/tmp/other-project',
      nativePath: null,
      tags: [],
      model: 'gpt',
    },
  };
  const registry = {
    getChat: mock((chatId) => sessions[chatId] ?? null),
    hasChat: mock((chatId) => chatId in sessions),
    addChat: mock(() => true),
    updateChat: mock(() => null),
    removeChat: mock(() => true),
    listAllChats: mock(() => sessions),
  };
  const settings = {
    getPinnedChatIds: mock(() => []),
    getNormalChatIds: mock(() => []),
    getArchivedChatIds: mock(() => []),
    getChatName: mock(() => null),
    recordChatStartup: mock(async () => undefined),
    ensureInNormal: mock(async () => undefined),
    removeFromAllOrderLists: mock(async () => undefined),
    removeSessionName: mock(async () => undefined),
    togglePin: mock(async () => ({ isPinned: true })),
    toggleArchive: mock(async () => ({ isArchived: true })),
  reorderChat: mock(async () => ({
    success: true,
    response: { success: true, chatId: 'chat', orderGroup: 'normal', changed: true },
  })),
  };
  const queue = {
    deleteChatQueueFile: mock(async () => undefined),
    submit: mock(async () => undefined),
    registerPendingUserInput: mock(async () => undefined),
    reserveDirectTurn: mock((chatId) => ({
      chatId,
      reservationId: 'reservation-1',
      executionAdmission: {
        signal: new AbortController().signal,
        markStarted() {},
      },
    })),
    releaseDirectTurn: mock(async () => undefined),
    completeDirectTurn: mock(async () => undefined),
    failDirectTurn: mock(async () => undefined),
    runReservedTurn: mock(async () => undefined),
    abortForChatDeletion: mock(async () => true),
    triggerDrain: mock(async () => undefined),
    readChatExecutionControl: mock(async () => ({
      entries: [],
      controlEntries: [],
      pause: null,
      version: 0,
    })),
    enqueueChat: mock(async () => ({ entry: { id: 'entry-1' }, queue: { entries: [], pause: null, version: 1 } })),
    dequeueChat: mock(async () => ({ entries: [], pause: null, version: 2 })),
    clearChatQueue: mock(async () => ({ entries: [], pause: null, version: 2 })),
    pauseChatQueue: mock(async () => ({ entries: [], pause: null, version: 2 })),
    resumeChatQueue: mock(async () => ({ entries: [], pause: null, version: 3 })),
  };
  const metadata = {
    listAllChatMetadata: mock(() => new Map()),
    getChatMetadata: mock(() => null),
    addNewChatMetadata: mock(() => undefined),
  };
  const chatViews = {
    page: mock(async () => ({
      transcriptViewId: 'view-1',
      messages: [],
      lastOrdinal: 0,
      pageOldestOrdinal: 0,
      pageNewestOrdinal: 0,
      hasMore: false,
    })),
  };
  const agents = {
    hasAgent: mock(() => true),
    supportsFork: mock(() => true),
    supportsImages: mock(() => true),
    isAgentSessionRunning: mock(() => false),
    getRunningSessions: mock(() => ({ claude: [] })),
    startSession: mock(async () => undefined),
    modelSupportsImages: mock(() => true),
    runSingleQuery: mock(async () => 'title'),
    resolvePermission: mock(() => undefined),
    updateSessionSettings: mock(async () => undefined),
  };
  const searchIndex = {
    catalogMayHaveChanged: mock(() => undefined),
    validateResultView: mock(() => true),
    status: mock(() => ({
      version: 1,
      phase: 'rebuilding',
      chats: { total: 3, indexed: 1, pending: 1, failed: 0, unindexed: 1 },
      queuedJobs: 1,
      resync: { completedChats: 1, totalChats: 2 },
      backlogRows: 5,
      activeChat: { position: 3, total: 8 },
      lastErrorCode: null,
      updatedAt: '2026-08-19T00:00:00.000Z',
    })),
    queryStats: mock(() => ({
      served: 7,
      timedOut: 1,
      rejectedBusy: 2,
      p50Ms: 10,
      p95Ms: 30,
      maxMs: 40,
      admissionP50Ms: 2,
      admissionP95Ms: 4,
      admissionMaxMs: 5,
      totalP50Ms: 12,
      totalP95Ms: 34,
      totalMaxMs: 45,
    })),
    search: mock((request) => ({
      mode: request.mode,
      snippetLimit: request.snippetLimit,
      results: request.allowedChatIds.length > 0 ? [
        {
          chatId: request.allowedChatIds[0],
          transcriptViewId: 'view-1',
          score: 1,
          matchedMessageCount: 1,
          snippets: [],
        },
      ] : [],
      page: {
        offset: request.offset,
        limit: request.limit ?? 20,
        total: request.allowedChatIds.length > 0 ? 1 : 0,
        hasMore: false,
        nextOffset: null,
      },
      index: {
        indexedChatCount: request.allowedChatIds.length,
        pendingChatCount: 0,
        failedChatCount: 0,
        unindexedChatCount: 0,
        unsupportedChatCount: 0,
        resultsTruncated: false,
        failedChats: [],
        failedChatsOmittedCount: 0,
      },
      removedStaleResultCount: 0,
    })),
  };
  const searchMaintenance = {
    rebuild: mock(async () => undefined),
  };
  const chatListProjector = {
    buildMany: mock((entries) => new Map(
      entries.map(([chatId]) => [chatId, {
          id: chatId,
          activity: {
            createdAt: createdAtByChat[chatId] ?? null,
            lastActivityAt: lastActivityAtByChat[chatId] ?? null,
            lastReadAt: null,
          },
        }]),
    )),
  };
  const commandLedger = createRouteCommandLedger();
  const routes = createChatRoutes({
    registry,
    settings,
    queue,
    processing: { phase: mock(() => null) },
    metadata,
    chatViews,
    agents,
    searchIndex: withoutSearchIndex ? undefined : searchIndex,
    transcriptSearchMaintenance: withoutSearchMaintenance ? undefined : searchMaintenance,
    chatListProjector,
    commandService: createRouteCommandService({
      registry,
      queue,
      settings,
      metadata,
      agents,
      commandLedger,
    }),
  });

  return { routes, searchIndex, searchMaintenance, registry, agents, chatListProjector };
}

async function postSearch(routes, body, signal) {
  const request = new Request('http://localhost/api/v1/chats/search', {
    method: 'POST',
    body: JSON.stringify(body),
    headers: { 'content-type': 'application/json' },
    signal,
  });
  const url = new URL(request.url);
  return routes['/api/v1/chats/search'].POST(request, url);
}

async function getStatus(routes) {
  const request = new Request('http://localhost/api/v1/chats/search/status');
  const url = new URL(request.url);
  return routes['/api/v1/chats/search/status'].GET(request, url);
}

async function postRebuild(routes, server) {
  const request = new Request('http://localhost/api/v1/chats/search/rebuild', {
    method: 'POST',
  });
  const url = new URL(request.url);
  return routes['/api/v1/chats/search/rebuild'].POST(request, url, server);
}

describe('POST /api/v1/chats/search', () => {
  it('[TLV5-SEARCH.11-ROUTE-01] forwards request cancellation to transcript search', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    const abort = new AbortController();

    await postSearch(routes, { query: 'needle' }, abort.signal);
    const forwarded = searchIndex.search.mock.calls[0][0].signal;
    expect(forwarded).toBeInstanceOf(AbortSignal);
    expect(forwarded.aborted).toBe(false);

    abort.abort();
    expect(forwarded.aborted).toBe(true);
  });

  it('returns a quiet client-closed response for caller cancellation', async () => {
    const { routes, searchIndex, chatListProjector } = createRoutesFixture();
    const abort = new AbortController();
    abort.abort();

    const response = await postSearch(routes, { query: 'needle' }, abort.signal);

    expect(response.status).toBe(499);
    expect(await response.text()).toBe('');
    expect(chatListProjector.buildMany).not.toHaveBeenCalled();
    expect(searchIndex.search).not.toHaveBeenCalled();
  });

  it('searches only requested chats that still exist in the registry', async () => {
    const {
      routes, searchIndex, registry, chatListProjector,
    } = createRoutesFixture();

    const response = await postSearch(routes, {
      query: 'needle',
      textTokens: ['needle'],
      chatIds: ['c2', 'missing', 'c2'],
      limit: 5,
    });

    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toMatchObject({
      query: 'needle',
      mode: 'page',
      snippetLimit: 3,
      page: { offset: 0, limit: 5, total: 1, hasMore: false, nextOffset: null },
      index: { indexedChatCount: 1, pendingChatCount: 0 },
    });
    expect(searchIndex.search).toHaveBeenCalledWith({
      query: 'needle',
      textTokens: ['needle'],
      allowedChatIds: ['c2'],
      sort: 'relevance',
      mode: 'page',
      offset: 0,
      limit: 5,
      snippetLimit: 3,
      signal: expect.any(AbortSignal),
    });
    expect(registry.listAllChats).not.toHaveBeenCalled();
    expect(registry.getChat.mock.calls.map(([chatId]) => chatId)).toEqual(['c2', 'missing']);
    expect(chatListProjector.buildMany.mock.calls[0][0].map(([chatId]) => chatId)).toEqual(['c2']);
  });

  it('echoes the exact submitted query while executing its normalized form', async () => {
    const { routes, searchIndex } = createRoutesFixture();

    const response = await postSearch(routes, {
      query: '  needle  ',
      textTokens: [' needle '],
    });

    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toMatchObject({ query: '  needle  ' });
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      query: 'needle',
      textTokens: ['needle'],
    }));
  });

  it('retains original literal spelling after HTTP trims padded browser tokens', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    for (const query of ['" #K\u0130-123 "', '"#K\u0130-123 "', 'foo \u00a0 #K\u0130-123']) {
      const response = await postSearch(routes, {
        query, textTokens: parseChatSearch(query).textTokens,
      });
      expect(response.status).toBe(200);
      const request = searchIndex.search.mock.calls.at(-1)[0];
      expect(compileChatSearchQuery(request.query, request.textTokens).clauses)
        .toContainEqual(compileChatSearchQuery('#K\u0130-123').clauses[0]);
    }
  });

  it('rejects compiled clause overflow before dispatching search', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    const query = JSON.stringify(Object.fromEntries(
      Array.from({ length: 9 }, (_, index) => [`key${index}`, `value${index}`]),
    ));
    const response = await postSearch(routes, { query });
    expect(response.status).toBe(400);
    expect(searchIndex.search).not.toHaveBeenCalled();
  });

  it('rejects compiled UTF-8 overflow before dispatching search', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    const response = await postSearch(routes, {
      query: '', textTokens: Array(8).fill('\u754c'.repeat(1_023) + '?'),
    });
    expect(response.status).toBe(400);
    await expect(response.json()).resolves.toMatchObject({ errorCode: 'VALIDATION_FAILED' });
    expect(searchIndex.search).not.toHaveBeenCalled();
  });

  it('applies the same searchable-term limit to raw and browser requests', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    const query = 'alpha - beta - gamma - delta - epsilon - zeta - eta - theta - iota';
    for (const textTokens of [undefined, parseChatSearch(query).textTokens]) {
      const response = await postSearch(routes, { query, textTokens });
      expect(response.status).toBe(200);
    }
    expect(searchIndex.search).toHaveBeenCalledTimes(2);
  });

  it('includes chats without checking project path availability', async () => {
    const { routes, searchIndex } = createRoutesFixture();

    const response = await postSearch(routes, {
      query: 'needle',
      chatIds: ['c1', 'c2'],
    });

    expect(response.status).toBe(200);
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      allowedChatIds: ['c1', 'c2'],
    }));
  });

  it('preserves deduplicated explicit request order for relevance search', async () => {
    const {
      routes, searchIndex, registry, chatListProjector,
    } = createRoutesFixture();

    const response = await postSearch(routes, {
      query: 'needle',
      chatIds: ['c2', 'c1', 'c2'],
    });

    expect(response.status).toBe(200);
    expect(registry.listAllChats).not.toHaveBeenCalled();
    expect(registry.getChat.mock.calls.map(([chatId]) => chatId)).toEqual(['c2', 'c1']);
    expect(chatListProjector.buildMany.mock.calls[0][0].map(([chatId]) => chatId))
      .toEqual(['c2', 'c1']);
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      allowedChatIds: ['c2', 'c1'],
    }));
  });

  it('searches all visible chats when chatIds is omitted', async () => {
    const { routes, searchIndex, registry, chatListProjector } = createRoutesFixture();

    const response = await postSearch(routes, { query: 'needle' });

    expect(response.status).toBe(200);
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      allowedChatIds: ['c1', 'c2'],
      sort: 'relevance',
      offset: 0,
    }));
    expect(registry.listAllChats).toHaveBeenCalledTimes(1);
    expect(chatListProjector.buildMany.mock.calls[0][0].map(([chatId]) => chatId))
      .toEqual(['c1', 'c2']);
  });

  it('orders activity search candidates by recent activity', async () => {
    const { routes, searchIndex } = createRoutesFixture({
      lastActivityAtByChat: {
        c1: '2026-01-01T00:00:00.000Z',
        c2: '2026-07-01T00:00:00.000Z',
      },
    });

    const response = await postSearch(routes, { query: 'needle', sort: 'activity' });

    expect(response.status).toBe(200);
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      allowedChatIds: ['c2', 'c1'],
    }));
  });

  it('matches the shared time comparator for decorated server ordering', async () => {
    const createdAtByChat = {
      c1: 'invalid',
      c2: '2026-07-01T00:00:00.000Z',
    };
    const lastActivityAtByChat = {
      c1: '2026-08-01T00:00:00.000Z',
      c2: '2026-01-01T00:00:00.000Z',
    };
    const timestamps = ['c1', 'c2'].map((id) => ({
      id,
      createdAt: createdAtByChat[id],
      lastActivityAt: lastActivityAtByChat[id],
    }));

    for (const sort of ['activity', 'created']) {
      const { routes, searchIndex } = createRoutesFixture({
        createdAtByChat,
        lastActivityAtByChat,
      });
      const response = await postSearch(routes, { query: 'needle', sort });
      const expected = [...timestamps]
        .sort((left, right) => compareChatOrderNewestFirst(sort)(left, right)
          || left.id.localeCompare(right.id))
        .map(({ id }) => id);

      expect(response.status).toBe(200);
      expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
        allowedChatIds: expected,
      }));
    }
  });

  it('searches no chats when chatIds is explicitly empty', async () => {
    const { routes, searchIndex } = createRoutesFixture();

    const response = await postSearch(routes, { query: 'needle', chatIds: [] });

    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toMatchObject({ page: { total: 0 } });
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      allowedChatIds: [],
    }));
  });

  it('orders explicit candidates by creation time and preserves page metadata', async () => {
    const { routes, searchIndex } = createRoutesFixture({
      createdAtByChat: {
        c1: '2026-01-01T00:00:00.000Z',
        c2: '2026-07-01T00:00:00.000Z',
      },
    });
    searchIndex.search.mockResolvedValueOnce({
      mode: 'page',
      snippetLimit: 3,
      results: [],
      page: { offset: 50, limit: 50, total: 80, hasMore: true, nextOffset: 75 },
      index: {
        indexedChatCount: 2,
        pendingChatCount: 0,
        failedChatCount: 0,
        unindexedChatCount: 0,
        unsupportedChatCount: 0,
        resultsTruncated: false,
        failedChats: [],
        failedChatsOmittedCount: 0,
      },
      removedStaleResultCount: 0,
    });
    const response = await postSearch(routes, {
      query: 'needle', chatIds: ['c1', 'missing', 'c2'], sort: 'created', offset: 50, limit: 50,
    });
    expect(response.status).toBe(200);
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      allowedChatIds: ['c2', 'c1'], sort: 'created', offset: 50, limit: 50,
    }));
    await expect(response.json()).resolves.toMatchObject({
      mode: 'page',
      snippetLimit: 3,
      page: { offset: 50, limit: 50, total: 80, hasMore: true, nextOffset: 75 },
    });
  });

  it('forwards a compact bounded-prefix projection', async () => {
    const { routes, searchIndex } = createRoutesFixture();

    const response = await postSearch(routes, {
      query: 'needle',
      mode: 'prefix',
      offset: 0,
      limit: 500,
      snippetLimit: 1,
    });

    expect(response.status).toBe(200);
    expect(searchIndex.search).toHaveBeenCalledWith(expect.objectContaining({
      mode: 'prefix',
      offset: 0,
      limit: 500,
      snippetLimit: 1,
    }));
    await expect(response.json()).resolves.toMatchObject({
      mode: 'prefix',
      snippetLimit: 1,
    });
  });

  it('rejects empty search requests', async () => {
    const { routes } = createRoutesFixture();

    const response = await postSearch(routes, { query: '   ' });

    expect(response.status).toBe(400);
  });

  it('rejects search inputs that exceed bounded parsing limits', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    const requests = [
      { query: 'x'.repeat(4_097) },
      { textTokens: Array(17).fill('token') },
      { query: 'needle', textTokens: Array(8_193).fill('') },
      { query: Array(33).fill('word').join(' ') },
      { textTokens: Array(16).fill('one two three') },
      { query: 'needle', chatIds: Array(10_001).fill('c1') },
      { query: 'needle', sort: 'oldest' },
      { query: 'needle', sort: [] },
      { query: 'needle', offset: -1 },
      { query: 'needle', offset: 1.5 },
      { query: 'needle', offset: '0' },
      { query: 'needle', offset: 10_000 },
      { query: 'needle', limit: -1 },
      { query: 'needle', limit: 0 },
      { query: 'needle', limit: 1.5 },
      { query: 'needle', limit: '50' },
      { query: 'needle', limit: 101 },
      { query: 'needle', mode: 'batch' },
      { query: 'needle', mode: [] },
      { query: 'needle', snippetLimit: 0 },
      { query: 'needle', snippetLimit: 4 },
      { query: 'needle', snippetLimit: 1.5 },
      { query: 'needle', snippetLimit: '1' },
      { query: 'needle', mode: 'prefix', snippetLimit: 1, offset: 1 },
      { query: 'needle', mode: 'prefix', limit: 500 },
      { query: 'needle', mode: 'prefix', snippetLimit: 1, limit: 501 },
    ];

    for (const request of requests) {
      const response = await postSearch(routes, request);
      expect(response.status).toBe(400);
    }
    expect(searchIndex.search).not.toHaveBeenCalled();
  });

  it('returns a non-retryable disabled response', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    const error = new TranscriptSearchUnavailableError(
      'TRANSCRIPT_SEARCH_DISABLED',
      'Transcript search is disabled',
      false,
    );
    searchIndex.search.mockImplementation(() => Promise.reject(error));

    const response = await postSearch(routes, { query: 'needle' });
    expect(response.status).toBe(409);
    await expect(response.json()).resolves.toMatchObject({
      errorCode: 'TRANSCRIPT_SEARCH_DISABLED',
      retryable: false,
    });
  });

  it('[TLV5-SEARCH.09-ROUTE-02] returns distinct retryable search failures', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    for (const code of ['SEARCH_TIMEOUT', 'SEARCH_INDEX_UNAVAILABLE', 'SEARCH_INDEX_BUSY']) {
      searchIndex.search.mockImplementationOnce(() => Promise.reject(
        new TranscriptSearchUnavailableError(code, 'Search is not ready', true),
      ));
      const response = await postSearch(routes, { query: 'needle' });
      expect(response.status).toBe(503);
      await expect(response.json()).resolves.toMatchObject({ errorCode: code, retryable: true });
    }
  });

  it('[TLV5-SEARCH.09-ROUTE-03] preserves committed-prefix results during indexing', async () => {
    const { routes, searchIndex } = createRoutesFixture();
    const result = {
      mode: 'page',
      snippetLimit: 3,
      results: [{
        chatId: 'c1', transcriptViewId: 'view-1', score: 3,
        matchedMessageCount: 1, snippets: [],
      }],
      index: {
        indexedChatCount: 1,
        pendingChatCount: 1,
        failedChatCount: 0,
        unindexedChatCount: 0,
        unsupportedChatCount: 0,
        resultsTruncated: false,
        failedChats: [],
        failedChatsOmittedCount: 0,
      },
      removedStaleResultCount: 0,
    };
    searchIndex.search.mockResolvedValueOnce(result);

    const response = await postSearch(routes, { query: 'needle', chatIds: ['c1', 'c2'] });

    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toMatchObject({
      results: result.results,
      index: result.index,
    });
  });
});

describe('GET /api/v1/chats/search/status', () => {
  it('[TLV5-SEARCH.09-ROUTE-01] returns exact status and query statistics', async () => {
    const { routes, searchIndex } = createRoutesFixture();

    const response = await getStatus(routes);

    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toEqual({
      ...searchIndex.status(),
      queryStats: searchIndex.queryStats(),
    });
  });

  it('returns the stable disabled snapshot when search is not configured', async () => {
    const { routes } = createRoutesFixture({ withoutSearchIndex: true });

    const response = await getStatus(routes);

    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toMatchObject({
      version: 1,
      phase: 'disabled',
      chats: { total: 0, indexed: 0, pending: 0, failed: 0, unindexed: 0 },
      queryStats: {
        served: 0,
        timedOut: 0,
        rejectedBusy: 0,
        p50Ms: 0,
        p95Ms: 0,
        maxMs: 0,
        admissionP50Ms: 0,
        admissionP95Ms: 0,
        admissionMaxMs: 0,
        totalP50Ms: 0,
        totalP95Ms: 0,
        totalMaxMs: 0,
      },
    });
  });
});

describe('POST /api/v1/chats/search/rebuild', () => {
  it('rebuilds the index and returns its immediate typed status', async () => {
    const { routes, searchIndex, searchMaintenance } = createRoutesFixture();
    const server = { timeout: mock(() => undefined) };

    const response = await postRebuild(routes, server);

    expect(response.status).toBe(200);
    expect(searchMaintenance.rebuild).toHaveBeenCalledTimes(1);
    expect(server.timeout).toHaveBeenCalledWith(expect.any(Request), 0);
    await expect(response.json()).resolves.toEqual({
      success: true,
      status: {
        ...searchIndex.status(),
        queryStats: searchIndex.queryStats(),
      },
    });
  });

  it('completes beyond a short Bun idle timeout', async () => {
    const { routes, searchMaintenance } = createRoutesFixture();
    searchMaintenance.rebuild.mockImplementationOnce(async () => {
      await Bun.sleep(4_500);
    });
    const server = Bun.serve({
      hostname: '0.0.0.0',
      port: 0,
      idleTimeout: 1,
      fetch(request, bunServer) {
        return routes['/api/v1/chats/search/rebuild'].POST(
          request,
          new URL(request.url),
          bunServer,
        );
      },
    });

    try {
      const response = await fetch(`http://127.0.0.1:${server.port}/api/v1/chats/search/rebuild`, {
        method: 'POST',
      });
      expect(response.status).toBe(200);
      expect(searchMaintenance.rebuild).toHaveBeenCalledTimes(1);
    } finally {
      await server.stop(true);
    }
  }, 10_000);

  it('rejects rebuild when transcript search is disabled', async () => {
    const { routes, searchMaintenance } = createRoutesFixture();
    searchMaintenance.rebuild.mockRejectedValueOnce(new TranscriptSearchSettingsError(
      'TRANSCRIPT_SEARCH_DISABLED',
      'Transcript search must be enabled before rebuilding the index',
    ));

    const response = await postRebuild(routes);

    expect(response.status).toBe(409);
    await expect(response.json()).resolves.toMatchObject({
      errorCode: 'TRANSCRIPT_SEARCH_DISABLED',
      retryable: false,
    });
  });

  it('reports unavailable rebuild infrastructure without invoking maintenance', async () => {
    const { routes, searchMaintenance } = createRoutesFixture({
      withoutSearchMaintenance: true,
    });

    const response = await postRebuild(routes);

    expect(response.status).toBe(503);
    expect(searchMaintenance.rebuild).not.toHaveBeenCalled();
    await expect(response.json()).resolves.toMatchObject({
      errorCode: 'SEARCH_INDEX_UNAVAILABLE',
      retryable: true,
    });
  });
});

describe('POST /api/v1/chats/search/navigate', () => {
  const request = (overrides = {}) => ({
    chatId: 'c1',
    transcriptViewId: 'view-1',
    ordinal: 3,
    ...overrides,
  });

  async function navigate(fixture, body) {
    return fixture.routes['/api/v1/chats/search/navigate'].POST(
      new Request('http://localhost/api/v1/chats/search/navigate', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(body),
      }),
    );
  }

  it('resolves a view-qualified ledger row', async () => {
    const fixture = createRoutesFixture();
    fixture.registry.getChat.mockImplementation(() => ({
      agentId: 'claude',
      agentSessionId: 's1',
      agentOwnershipEpoch: 'owner-1',
      carryOverSegments: [],
      projectPath: '/tmp/project',
      tags: [],
      model: 'sonnet',
    }));

    const response = await navigate(fixture, request());

    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toEqual({ chatId: 'c1', ordinal: 3 });
    expect(fixture.searchIndex.validateResultView)
      .toHaveBeenCalledWith('c1', 'view-1');
  });

  it('rejects a result whose transcript view was replaced', async () => {
    const fixture = createRoutesFixture();
    fixture.searchIndex.validateResultView.mockImplementation(() => false);

    const response = await navigate(fixture, request());

    expect(response.status).toBe(409);
    await expect(response.json()).resolves.toMatchObject({
      errorCode: 'SEARCH_RESULT_STALE',
    });
  });

  it('validates the navigation payload', async () => {
    const fixture = createRoutesFixture();

    const response = await navigate(fixture, request({ ordinal: 0 }));

    expect(response.status).toBe(400);
    await expect(response.json()).resolves.toMatchObject({
      errorCode: 'VALIDATION_FAILED',
    });
  });
});
